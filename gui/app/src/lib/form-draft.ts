// The state behind an edited form: pure functions over the host's FormDescription. The host
// validates, previews and writes every edit (crates/sparq-forms `review`); this module only
// keeps the draft, and hands it over in the form the host expects.
import {
  assertChangeSet,
  assertDescription,
  termKey,
  type ChangeSet,
  type FormDescription,
  type FormField,
  type FormValue,
  type TermRef,
  type TripleRef,
  type ValidationHint,
} from "./form-description.js";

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

/**
 * A value whose control holds nothing. Clearing a control means "no value", as in other DASH
 * editors, rather than an empty string or an invalid empty IRI.
 */
export function withTerm(value: FormValue | undefined, term: TermRef): FormValue {
  const next: FormValue = { ...value, term };
  delete next.placeholder;
  // A nested form describes the node it was derived for, not whatever replaces it.
  if (value && termKey(value.term) !== termKey(term)) delete next.nested;
  return term.value === "" ? { ...next, placeholder: true } : next;
}

/** The draft without rows that have no value: what the host reviews. */
export function submittable(form: FormDescription): FormDescription {
  return mapFields(form, (field) => ({
    ...field,
    values: field.values
      .filter((value) => !value.placeholder)
      .map((value) => (value.nested ? { ...value, nested: submittable(value.nested) } : value)),
  }));
}

/** Whether the draft, or a change outside its fields, differs from the stored form. */
export function isDirty(stored: FormDescription, draft: FormDescription, patch: ChangeSet): boolean {
  return patch.added.length + patch.removed.length > 0 ||
    valueRows(stored).join("\n") !== valueRows(submittable(draft)).join("\n");
}

/** Whether two derivations show the same values, whatever their order. */
export function sameValues(a: FormDescription, b: FormDescription): boolean {
  return valueRows(a).join("\n") === valueRows(b).join("\n");
}

function valueRows(form: FormDescription): string[] {
  return form.groups
    .flatMap((group) => group.fields)
    .flatMap((field) => field.values.map((value) => JSON.stringify([
      field.path, termKey(value.term), value.nested ? valueRows(value.nested) : [],
    ])))
    .sort();
}

/**
 * The draft with the validation of a review of it. The review's own values are not taken over:
 * a control must not change under the cursor, and rows without a value are only in the draft.
 */
export function withValidation(draft: FormDescription, reviewed: FormDescription): FormDescription {
  const merged = mapFields(draft, (field, g, f) => {
    const other = reviewed.groups[g]?.fields[f];
    if (!other || other.path !== field.path) return field;
    return {
      ...field,
      validation: other.validation,
      values: field.values.map((value) => {
        const nested = value.nested && other.values
          .find((candidate) => candidate.nested && termKey(candidate.term) === termKey(value.term))
          ?.nested;
        return value.nested && nested
          ? { ...value, nested: withValidation(value.nested, nested) }
          : value;
      }),
    };
  });
  return { ...merged, validation: reviewed.validation };
}

/** A created node whose sub-form only the host can derive. */
export function needsRederive(form: FormDescription): boolean {
  return form.groups.flatMap((group) => group.fields).some((field) =>
    field.values.some((value) =>
      value.nested
        ? needsRederive(value.nested)
        : !!field.constraints.node_shape && value.term.kind === "bnode" &&
          value.term.value.startsWith("new-")));
}

export interface PlacedHint {
  hint: ValidationHint;
  /** The field's label, or null for a result about the resource as a whole. */
  label: string | null;
}

/** Every validation result in the form, including its nested forms. */
export function hintsOf(form: FormDescription): PlacedHint[] {
  return [
    ...(form.validation ?? []).map((hint) => ({ hint, label: null })),
    ...form.groups.flatMap((group) => group.fields).flatMap((field) => [
      ...(field.validation ?? []).map((hint) => ({ hint, label: field.label })),
      ...field.values.flatMap((value) => (value.nested ? hintsOf(value.nested) : [])),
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
export function composeChanges(first: ChangeSet, next: ChangeSet): ChangeSet {
  const merge = (own: TripleRef[], undone: TripleRef[], more: TripleRef[]) => {
    const drop = new Set(undone.map(tripleKey));
    const out = new Map(own.filter((t) => !drop.has(tripleKey(t))).map((t) => [tripleKey(t), t]));
    for (const triple of more) out.set(tripleKey(triple), triple);
    return [...out.values()];
  };
  return {
    added: merge(first.added, next.removed, next.added),
    removed: merge(first.removed, next.added, next.removed),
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
