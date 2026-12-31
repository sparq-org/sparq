// [GPT-5.6] sq-lsp7k.1.2 — TypeScript mirror of sparq-forms' serde JSON contract.
// This module only validates/consumes F1 output. Widget selection remains owned by
// crates/sparq-forms; the renderer must never infer a widget from constraints again.

export type FormMode = "view" | "edit";
export type TermKind = "iri" | "bnode" | "literal" | "triple";
export type GroupKind = "default" | "declared" | "other";
const SHAPE_VIA = [
  "target-node", "target-class", "applicable-to-class", "target-subjects-of",
  "target-objects-of", "explicit",
] as const;
export type ShapeVia = (typeof SHAPE_VIA)[number];

export type TextDirection = "ltr" | "rtl";
export interface TermRef {
  kind: TermKind; value: string; datatype?: string; language?: string; direction?: TextDirection;
}
export interface ShapeChoice { shape: TermRef; label?: string; via: ShapeVia }
export interface WidgetChoice {
  editor?: string; viewer?: string; explicit?: boolean; score?: number;
  editor_alternatives?: string[]; viewer_alternatives?: string[];
}
export interface Constraints {
  min_count?: number; max_count?: number; datatype?: string[]; class?: TermRef[];
  node_kind?: string[]; in_values?: TermRef[]; pattern?: string; pattern_flags?: string;
  min_length?: number; max_length?: number; min_inclusive?: TermRef; max_inclusive?: TermRef;
  min_exclusive?: TermRef; max_exclusive?: TermRef; language_in?: string[];
  unique_lang?: boolean; single_line?: boolean; root_class?: TermRef;
  node_shape?: TermRef; or?: Constraints[];
}
export interface FormValue {
  term: TermRef; label?: string; nested?: FormDescription;
  /** One form per reifier of the triple that gives the field this value. */
  annotations?: FormDescription[];
  /** The class of a node this edit creates. */
  instance_of?: TermRef;
  /** Client-only: a row with no value yet. Never sent to the host (see form-draft.ts). */
  placeholder?: boolean;
}
export interface TripleRef { subject: TermRef; predicate: string; object: TermRef }
export interface ChangeSet { added: TripleRef[]; removed: TripleRef[] }
export interface Suggestion { kind: string; message: string; changes: ChangeSet; update?: string }
export interface ValidationHint {
  source_component: string; message: string; value?: TermRef; severity: string;
  suggestions?: Suggestion[];
}
export interface ComputedValues { values: FormValue[]; error?: string; cut?: boolean }
export interface Instantiable { classes: { class: TermRef; label?: string }[]; cut?: boolean }
export interface FormField {
  property_shape?: TermRef; path: string; inverse?: boolean; label: string; description?: string;
  order?: number; required?: boolean; multi: boolean; editable: boolean; widget: WidgetChoice;
  values: FormValue[]; constraints: Constraints; hidden?: boolean; composite?: boolean;
  default_value?: TermRef; validation?: ValidationHint[]; role?: string;
  computed?: ComputedValues; annotation_shape?: TermRef; annotation_required?: boolean;
  instantiable?: Instantiable;
}
export interface FormGroup {
  kind: GroupKind; group?: TermRef; label?: string; order?: number; fields: FormField[];
}
export interface FormDescription {
  focus: TermRef; label?: string; mode: FormMode; role?: string; shapes: ShapeChoice[];
  shape?: TermRef; groups: FormGroup[]; validation?: ValidationHint[];
  /** Some values that have a sub-form come without it: there are too many. */
  sub_forms_cut?: boolean;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}
function isTermRef(value: unknown): value is TermRef {
  return isRecord(value) &&
    (value.kind === "iri" || value.kind === "bnode" || value.kind === "literal" || value.kind === "triple") &&
    typeof value.value === "string" &&
    (value.datatype === undefined || (value.kind === "literal" && typeof value.datatype === "string")) &&
    (value.language === undefined || (value.kind === "literal" && typeof value.language === "string")) &&
    (value.direction === undefined || (value.kind === "literal" && !!value.language &&
      (value.direction === "ltr" || value.direction === "rtl")));
}
function invalid(path: string, expectation: string): never {
  throw new Error(`${path} ${expectation}`);
}
function assertOptionalString(value: unknown, path: string): void {
  if (value !== undefined && typeof value !== "string") invalid(path, "must be a string");
}
function assertOptionalBoolean(value: unknown, path: string): void {
  if (value !== undefined && typeof value !== "boolean") invalid(path, "must be a boolean");
}
function assertOptionalNumber(value: unknown, path: string): void {
  if (value !== undefined && (typeof value !== "number" || !Number.isFinite(value))) {
    invalid(path, "must be a finite number");
  }
}
function assertTerm(value: unknown, path: string): asserts value is TermRef {
  if (!isTermRef(value)) invalid(path, "must be a term reference");
}
function assertStringArray(value: unknown, path: string): void {
  if (!Array.isArray(value) || value.some((entry) => typeof entry !== "string")) {
    invalid(path, "must be an array of strings");
  }
}
function assertTermArray(value: unknown, path: string): void {
  if (!Array.isArray(value)) invalid(path, "must be an array of term references");
  value.forEach((entry, index) => assertTerm(entry, `${path}[${index}]`));
}
function assertConstraints(value: unknown, path: string): asserts value is Constraints {
  if (!isRecord(value)) invalid(path, "must be an object");
  for (const key of ["datatype", "node_kind", "language_in"] as const) {
    if (value[key] !== undefined) assertStringArray(value[key], `${path}.${key}`);
  }
  for (const key of ["class", "in_values"] as const) {
    if (value[key] !== undefined) assertTermArray(value[key], `${path}.${key}`);
  }
  for (const key of ["min_inclusive", "max_inclusive", "min_exclusive", "max_exclusive", "root_class", "node_shape"] as const) {
    if (value[key] !== undefined) assertTerm(value[key], `${path}.${key}`);
  }
  for (const key of ["min_count", "max_count", "min_length", "max_length"] as const) {
    const count = value[key];
    if (count !== undefined && (typeof count !== "number" || !Number.isInteger(count) || count < 0)) {
      invalid(`${path}.${key}`, "must be a whole number, zero or more");
    }
  }
  for (const key of ["pattern", "pattern_flags"] as const) {
    assertOptionalString(value[key], `${path}.${key}`);
  }
  for (const key of ["unique_lang", "single_line"] as const) {
    assertOptionalBoolean(value[key], `${path}.${key}`);
  }
  if (value.or !== undefined) {
    if (!Array.isArray(value.or)) invalid(`${path}.or`, "must be an array");
    value.or.forEach((branch, index) => assertConstraints(branch, `${path}.or[${index}]`));
  }
}
function assertWidget(value: unknown, path: string): asserts value is WidgetChoice {
  if (!isRecord(value)) invalid(path, "must be an object");
  assertOptionalString(value.editor, `${path}.editor`);
  assertOptionalString(value.viewer, `${path}.viewer`);
  assertOptionalBoolean(value.explicit, `${path}.explicit`);
  assertOptionalNumber(value.score, `${path}.score`);
  if (value.editor_alternatives !== undefined) {
    assertStringArray(value.editor_alternatives, `${path}.editor_alternatives`);
  }
  if (value.viewer_alternatives !== undefined) {
    assertStringArray(value.viewer_alternatives, `${path}.viewer_alternatives`);
  }
}
function assertHints(value: unknown, path: string): void {
  if (value === undefined) return;
  if (!Array.isArray(value)) invalid(path, "must be an array");
  value.forEach((hint, index) => {
    const hintPath = `${path}[${index}]`;
    if (!isRecord(hint)) invalid(hintPath, "must be an object");
    for (const key of ["source_component", "message", "severity"] as const) {
      if (typeof hint[key] !== "string") invalid(`${hintPath}.${key}`, "must be a string");
    }
    if (hint.value !== undefined) assertTerm(hint.value, `${hintPath}.value`);
    if (hint.suggestions === undefined) return;
    if (!Array.isArray(hint.suggestions)) invalid(`${hintPath}.suggestions`, "must be an array");
    hint.suggestions.forEach((suggestion, at) => {
      const suggestionPath = `${hintPath}.suggestions[${at}]`;
      if (!isRecord(suggestion)) invalid(suggestionPath, "must be an object");
      for (const key of ["kind", "message"] as const) {
        if (typeof suggestion[key] !== "string") {
          invalid(`${suggestionPath}.${key}`, "must be a string");
        }
      }
      assertOptionalString(suggestion.update, `${suggestionPath}.update`);
      assertChangeSet(suggestion.changes, `${suggestionPath}.changes`);
    });
  });
}
export function assertChangeSet(value: unknown, path: string): asserts value is ChangeSet {
  if (!isRecord(value)) invalid(path, "must be an object");
  for (const key of ["added", "removed"] as const) {
    const triples = value[key];
    if (!Array.isArray(triples)) invalid(`${path}.${key}`, "must be an array");
    triples.forEach((triple, index) => {
      const triplePath = `${path}.${key}[${index}]`;
      if (!isRecord(triple)) invalid(triplePath, "must be an object");
      assertTerm(triple.subject, `${triplePath}.subject`);
      if (typeof triple.predicate !== "string") invalid(`${triplePath}.predicate`, "must be a string");
      assertTerm(triple.object, `${triplePath}.object`);
    });
  }
}
function assertValues(values: unknown, path: string): asserts values is FormValue[] {
  if (!Array.isArray(values)) invalid(path, "must be an array");
  values.forEach((value, index) => {
    const valuePath = `${path}[${index}]`;
    if (!isRecord(value)) invalid(valuePath, "must be an object");
    assertTerm(value.term, `${valuePath}.term`);
    assertOptionalBoolean(value.placeholder, `${valuePath}.placeholder`);
    assertOptionalString(value.label, `${valuePath}.label`);
    if (value.nested !== undefined) assertDescription(value.nested, `${valuePath}.nested`);
    if (value.instance_of !== undefined) assertTerm(value.instance_of, `${valuePath}.instance_of`);
    if (value.annotations === undefined) return;
    if (!Array.isArray(value.annotations)) invalid(`${valuePath}.annotations`, "must be an array");
    value.annotations.forEach((annotation, at) =>
      assertDescription(annotation, `${valuePath}.annotations[${at}]`));
  });
}
export function assertDescription(value: unknown, path: string): asserts value is FormDescription {
  if (!isRecord(value)) invalid(path, "must be a JSON object");
  assertTerm(value.focus, `${path}.focus`);
  if (value.mode !== "view" && value.mode !== "edit") {
    invalid(`${path}.mode`, 'must be "view" or "edit"');
  }
  assertOptionalBoolean(value.sub_forms_cut, `${path}.sub_forms_cut`);
  assertOptionalString(value.role, `${path}.role`);
  assertOptionalString(value.label, `${path}.label`);
  if (!Array.isArray(value.shapes)) invalid(`${path}.shapes`, "must be an array");
  value.shapes.forEach((shape, index) => {
    const shapePath = `${path}.shapes[${index}]`;
    if (!isRecord(shape)) invalid(shapePath, "must be an object");
    assertTerm(shape.shape, `${shapePath}.shape`);
    assertOptionalString(shape.label, `${shapePath}.label`);
    if (!(SHAPE_VIA as readonly unknown[]).includes(shape.via)) {
      invalid(`${shapePath}.via`, "must be a supported shape-selection reason");
    }
  });
  if (value.shape !== undefined) assertTerm(value.shape, `${path}.shape`);
  assertHints(value.validation, `${path}.validation`);
  if (!Array.isArray(value.groups)) invalid(`${path}.groups`, "must be an array");
  value.groups.forEach((group, groupIndex) => {
    const groupPath = `${path}.groups[${groupIndex}]`;
    if (!isRecord(group)) invalid(groupPath, "must be an object");
    if (group.kind !== "default" && group.kind !== "declared" && group.kind !== "other") {
      invalid(`${groupPath}.kind`, "must be default, declared, or other");
    }
    if (group.group !== undefined) assertTerm(group.group, `${groupPath}.group`);
    assertOptionalString(group.label, `${groupPath}.label`);
    assertOptionalNumber(group.order, `${groupPath}.order`);
    if (!Array.isArray(group.fields)) invalid(`${groupPath}.fields`, "must be an array");
    group.fields.forEach((field, fieldIndex) => {
      const fieldPath = `${groupPath}.fields[${fieldIndex}]`;
      if (!isRecord(field)) invalid(fieldPath, "must be an object");
      if (field.property_shape !== undefined) assertTerm(field.property_shape, `${fieldPath}.property_shape`);
      if (typeof field.path !== "string") invalid(`${fieldPath}.path`, "must be a string");
      if (typeof field.label !== "string") invalid(`${fieldPath}.label`, "must be a string");
      assertOptionalString(field.description, `${fieldPath}.description`);
      assertOptionalNumber(field.order, `${fieldPath}.order`);
      assertOptionalBoolean(field.inverse, `${fieldPath}.inverse`);
      assertOptionalBoolean(field.required, `${fieldPath}.required`);
      assertOptionalBoolean(field.hidden, `${fieldPath}.hidden`);
      assertOptionalBoolean(field.composite, `${fieldPath}.composite`);
      if (field.default_value !== undefined) assertTerm(field.default_value, `${fieldPath}.default_value`);
      assertHints(field.validation, `${fieldPath}.validation`);
      if (typeof field.multi !== "boolean") invalid(`${fieldPath}.multi`, "must be a boolean");
      if (typeof field.editable !== "boolean") invalid(`${fieldPath}.editable`, "must be a boolean");
      assertWidget(field.widget, `${fieldPath}.widget`);
      assertConstraints(field.constraints, `${fieldPath}.constraints`);
      assertValues(field.values, `${fieldPath}.values`);
      assertOptionalString(field.role, `${fieldPath}.role`);
      assertOptionalBoolean(field.annotation_required, `${fieldPath}.annotation_required`);
      if (field.annotation_shape !== undefined) {
        assertTerm(field.annotation_shape, `${fieldPath}.annotation_shape`);
      }
      if (field.computed !== undefined) {
        const computedPath = `${fieldPath}.computed`;
        if (!isRecord(field.computed)) invalid(computedPath, "must be an object");
        assertValues(field.computed.values, `${computedPath}.values`);
        assertOptionalString(field.computed.error, `${computedPath}.error`);
        assertOptionalBoolean(field.computed.cut, `${computedPath}.cut`);
      }
      if (field.instantiable !== undefined) {
        const choicesPath = `${fieldPath}.instantiable`;
        if (!isRecord(field.instantiable)) invalid(choicesPath, "must be an object");
        assertOptionalBoolean(field.instantiable.cut, `${choicesPath}.cut`);
        const { classes } = field.instantiable;
        if (!Array.isArray(classes)) invalid(`${choicesPath}.classes`, "must be an array");
        classes.forEach((choice, index) => {
          const choicePath = `${choicesPath}.classes[${index}]`;
          if (!isRecord(choice)) invalid(choicePath, "must be an object");
          assertTerm(choice.class, `${choicePath}.class`);
          assertOptionalString(choice.label, `${choicePath}.label`);
        });
      }
    });
  });
}

/** Parses the exact JSON emitted by `sparq_forms::FormDescription`. */
export function parseFormDescription(json: string): FormDescription {
  const value: unknown = JSON.parse(json);
  assertDescription(value, "FormDescription");
  return value;
}

export function termKey(term: TermRef): string {
  const implied = term.language
    ? "http://www.w3.org/1999/02/22-rdf-syntax-ns#" + (term.direction ? "dirLangString" : "langString")
    : "http://www.w3.org/2001/XMLSchema#string";
  const datatype = term.datatype === implied ? null : term.datatype;
  return JSON.stringify([
    term.kind, term.value, datatype ?? null, term.language?.toLowerCase() ?? null,
    ...(term.direction ? [term.direction] : []),
  ]);
}
/** `@en`, `@ar--rtl`, or nothing. */
export function languageTag({ language, direction }: TermRef): string {
  return language ? `@${language}${direction ? `--${direction}` : ""}` : "";
}
/** The forms below a value: of the part it is, and of its annotations. */
export function subForms(value: FormValue): FormDescription[] {
  return [...(value.nested ? [value.nested] : []), ...(value.annotations ?? [])];
}
export function termLabel(term: TermRef): string {
  if (term.kind !== "iri") return term.value;
  const clean = term.value.replace(/\/$/, "");
  const boundary = Math.max(clean.lastIndexOf("#"), clean.lastIndexOf("/"));
  return boundary >= 0 ? clean.slice(boundary + 1) || term.value : term.value;
}
