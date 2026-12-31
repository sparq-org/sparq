// (#2700) The visual query builder's model: what is on the canvas and which query options are
// set. Pure data and pure edits. `builder-sparql.ts` writes it as SPARQL and `builder-parse.ts`
// reads such SPARQL back; positions are the only part of a model that no query text carries.

import { isPrefixLabel, type PrefixBinding } from "@sparq/client";

import { freeSpot, SPACING_X } from "./builder-layout.js";

export interface LiteralValue {
  value: string;
  /** Absent for a plain or language-tagged string. */
  datatype?: string;
  language?: string;
}

export type NodeTerm =
  | { kind: "variable"; name: string }
  | { kind: "iri"; iri: string }
  | ({ kind: "literal" } & LiteralValue);

export interface BuilderNode {
  id: string;
  term: NodeTerm;
  x: number;
  y: number;
}

export type PredicateTerm = { kind: "iri"; iri: string } | { kind: "variable"; name: string };

/** The part of the pattern every result must match. Every other group id is in `groups`. */
export const REQUIRED = "required";

/** One triple pattern. Order in the model is order in the query. */
export type Statement =
  | { id: string; kind: "class"; node: string; iri: string; group: string }
  /** `predicate` is null until one is chosen. */
  | { id: string; kind: "link"; from: string; to: string; predicate: PredicateTerm | null; group: string };

export const COMPARE_OPERATORS = ["=", "!=", "<", "<=", ">", ">="] as const;
export type CompareOperator = (typeof COMPARE_OPERATORS)[number];

export type FilterValue = { kind: "iri"; iri: string } | ({ kind: "literal" } & LiteralValue);

export type Condition =
  | { kind: "compare"; operator: CompareOperator; value: FilterValue }
  | { kind: "text"; match: "contains" | "starts" | "ends"; text: string; ignoreCase: boolean }
  /** `range` is a language range: `en` matches `en-GB` too, `*` any tag. */
  | { kind: "language"; range: string }
  | { kind: "datatype"; iri: string }
  | { kind: "bound"; present: boolean };

export interface BuilderFilter {
  id: string;
  variable: string;
  condition: Condition;
  group: string;
}

/** `OPTIONAL { … }`, or `{ … } UNION { … }` with one group id per branch. Groups do not nest. */
export type BuilderGroup =
  | { id: string; kind: "optional" }
  | { id: string; kind: "union"; branches: string[] };

export const AGGREGATE_FUNCTIONS = ["COUNT", "SUM", "AVG", "MIN", "MAX", "SAMPLE"] as const;
export type AggregateFunction = (typeof AGGREGATE_FUNCTIONS)[number];

export interface Aggregate {
  id: string;
  fn: AggregateFunction;
  distinct: boolean;
  /** Null counts rows, `COUNT(*)`. */
  variable: string | null;
  alias: string;
}

export interface OrderKey {
  variable: string;
  descending: boolean;
}

export interface BuilderModel {
  nodes: BuilderNode[];
  statements: Statement[];
  filters: BuilderFilter[];
  groups: BuilderGroup[];
  /** Match inside this named graph; null matches the default graph. */
  graph: string | null;
  distinct: boolean;
  /** Variables shown as columns, in order. Not used while summarising. */
  columns: string[];
  /** Any key or aggregate turns the query into a summary with these as its columns. */
  groupBy: string[];
  aggregates: Aggregate[];
  orderBy: OrderKey[];
  limit: number | null;
  /** Prefixes the user's own text declared; they win over the common ones. */
  prefixes: PrefixBinding[];
}

/** New drafts carry a visible LIMIT, so a half-drawn pattern cannot return a flood of rows. */
export const DEFAULT_LIMIT = 100;

export function emptyModel(): BuilderModel {
  return {
    nodes: [],
    statements: [],
    filters: [],
    groups: [],
    graph: null,
    distinct: false,
    columns: [],
    groupBy: [],
    aggregates: [],
    orderBy: [],
    limit: DEFAULT_LIMIT,
    prefixes: [],
  };
}

// ── Names ───────────────────────────────────────────────────────────────────────────────────

/** A character SPARQL allows anywhere in a variable name. */
export function isNameChar(char: string): boolean {
  return /^[0-9_]$/.test(char) || (char !== "" && isPrefixLabel(char));
}

/** Whether `name` can follow `?`. Stricter than SPARQL only in refusing combining marks. */
export function isVariableName(name: string): boolean {
  return name !== "" && [...name].every(isNameChar);
}

/** Variables of the pattern: nodes and predicates, in order of appearance. */
export function patternVariables(model: BuilderModel): string[] {
  const names = new Set<string>();
  for (const { term } of model.nodes) if (term.kind === "variable") names.add(term.name);
  for (const s of model.statements) {
    if (s.kind === "link" && s.predicate?.kind === "variable") names.add(s.predicate.name);
  }
  return [...names];
}

function takenNames(model: BuilderModel): Set<string> {
  return new Set([...patternVariables(model), ...model.aggregates.map((a) => a.alias)]);
}

/** A free variable name close to `wish`, which may be any text (a label, an IRI's last part). */
export function freeName(model: BuilderModel, wish: string): string {
  return availableName(takenNames(model), wish);
}

function availableName(taken: Set<string>, wish: string): string {
  const cleaned = [...wish].map((c) => (isNameChar(c) ? c : "_")).join("").replace(/^_+|_+$/g, "");
  const first = cleaned === "" ? "x" : String.fromCodePoint(cleaned.codePointAt(0)!);
  const lower = first.toLowerCase();
  const base = (isVariableName(lower) ? lower : first) + cleaned.slice(first.length);
  if (!taken.has(base)) return base;
  let n = 2;
  while (taken.has(`${base}${n}`)) n++;
  return `${base}${n}`;
}

/** The last part of an IRI, as a starting point for {@link freeName}. */
export function nameFromIri(iri: string): string {
  const name = /([^/#:]+)[/#]*$/.exec(iri)?.[1] ?? "";
  try {
    return decodeURIComponent(name);
  } catch {
    return name;
  }
}

/** Why `name` cannot be given to a variable now called `current` (null: a new one), or null. */
export function nameProblem(model: BuilderModel, name: string, current: string | null): string | null {
  if (!isVariableName(name)) return "Use letters, digits and underscores only.";
  if (name !== current && takenNames(model).has(name)) return `?${name} is already used.`;
  return null;
}

// ── Lookups ─────────────────────────────────────────────────────────────────────────────────

export function newId(model: BuilderModel): string {
  let max = 0;
  const see = (id: string) => {
    const n = /^i(\d+)$/.exec(id);
    if (n) max = Math.max(max, Number(n[1]));
  };
  for (const list of [model.nodes, model.statements, model.filters, model.aggregates]) {
    for (const item of list) see(item.id);
  }
  for (const group of model.groups) {
    see(group.id);
    if (group.kind === "union") group.branches.forEach(see);
  }
  return `i${max + 1}`;
}

export function nodeById(model: BuilderModel, id: string): BuilderNode | undefined {
  return model.nodes.find((n) => n.id === id);
}

/** Every group an item can be in, with its name: "Required", "Optional 1", "Either/or 1, B". */
export function groupChoices(model: BuilderModel): { id: string; label: string }[] {
  let optionals = 0;
  let unions = 0;
  return [
    { id: REQUIRED, label: "Required" },
    ...model.groups.flatMap((group) => {
      if (group.kind === "optional") return [{ id: group.id, label: `Optional ${++optionals}` }];
      unions++;
      return group.branches.map((id, i) => ({
        id,
        label: `Either/or ${unions}, ${branchLetter(i)}`,
      }));
    }),
  ];
}

export function branchLetter(index: number): string {
  return index < 26 ? String.fromCharCode(65 + index) : String(index + 1);
}

export function groupLabel(model: BuilderModel, id: string): string {
  return groupChoices(model).find((g) => g.id === id)?.label ?? "Required";
}

/** What a node is besides its name: its classes and how many filters it has. */
export interface NodeDetail {
  text: string;
  /** The part of the query it belongs to, when that is not the required one. */
  part?: string;
}

/** The required classes together, then each class of another part, then the filters. */
export function nodeDetails(model: BuilderModel, node: BuilderNode, caption: (iri: string) => string): NodeDetail[] {
  const classes = model.statements.flatMap((s) => (s.kind === "class" && s.node === node.id ? [s] : []));
  const required = classes.filter((s) => s.group === REQUIRED).map((s) => caption(s.iri));
  const { term } = node;
  const filters = term.kind === "variable" ? model.filters.filter((f) => f.variable === term.name).length : 0;
  return [
    ...(required.length > 0 ? [{ text: required.join(", ") }] : []),
    ...classes
      .filter((s) => s.group !== REQUIRED)
      .map((s) => ({ text: caption(s.iri), part: groupLabel(model, s.group) })),
    ...(filters > 0 ? [{ text: `${filters} ${filters === 1 ? "filter" : "filters"}` }] : []),
  ];
}

export const detailText = ({ text, part }: NodeDetail) => (part === undefined ? text : `${text} (${part})`);

export function isSummary(model: BuilderModel): boolean {
  return model.groupBy.length > 0 || model.aggregates.length > 0;
}

/** Names a sort key may use: what the results are made of. */
export function sortableNames(model: BuilderModel): string[] {
  return isSummary(model)
    ? [...model.groupBy, ...model.aggregates.map((a) => a.alias)]
    : patternVariables(model);
}

// ── Edits. Each returns a new model and leaves references consistent. ───────────────────────

/** Drop what refers to a variable that no longer exists, and groups with no statement left. */
function tidy(model: BuilderModel): BuilderModel {
  const names = new Set(patternVariables(model));
  const has = (name: string) => names.has(name);
  const used = new Set(model.statements.map((s) => s.group));
  const empty = model.groups.filter((g) => !(g.kind === "union" ? g.branches : [g.id]).some((id) => used.has(id)));
  const next = empty.reduce((m, g) => removeGroup(m, g.id), {
    ...model,
    filters: model.filters.filter((f) => has(f.variable)),
    columns: model.columns.filter(has),
    groupBy: model.groupBy.filter(has),
    aggregates: model.aggregates.filter((a) => a.variable === null || has(a.variable)),
  });
  const sortable = new Set(sortableNames(next));
  return { ...next, orderBy: next.orderBy.filter((k) => sortable.has(k.variable)) };
}

function withColumn(model: BuilderModel, name: string): BuilderModel {
  return model.columns.includes(name) ? model : { ...model, columns: [...model.columns, name] };
}

export function addNode(
  model: BuilderModel,
  term: NodeTerm,
  at: { x: number; y: number } = { x: 40, y: 40 },
): { model: BuilderModel; id: string } {
  const id = newId(model);
  const node = { id, term, ...freeSpot(model.nodes, at) };
  const next = { ...model, nodes: [...model.nodes, node] };
  return { model: term.kind === "variable" ? withColumn(next, term.name) : next, id };
}

/** Insert a statement after the last one about the same subject in the same group. */
function insertStatement(model: BuilderModel, statement: Statement): BuilderModel {
  const subject = (s: Statement) => (s.kind === "class" ? s.node : s.from);
  const near = (s: Statement) => s.group === statement.group && subject(s) === subject(statement);
  const statements = [...model.statements];
  let at = statements.length;
  if (statement.kind === "class") {
    // `?x a ex:C` reads best before the rest of what is said about ?x.
    const first = statements.findIndex(near);
    if (first >= 0) at = first;
  } else {
    const last = statements.map(near).lastIndexOf(true);
    if (last >= 0) at = last + 1;
  }
  statements.splice(at, 0, statement);
  return { ...model, statements };
}

export function addClass(
  model: BuilderModel,
  node: string,
  iri: string,
  group: string = REQUIRED,
): BuilderModel {
  const same = model.statements.some(
    (s) => s.kind === "class" && s.node === node && s.iri === iri && s.group === group,
  );
  if (same) return model;
  return insertStatement(model, { id: newId(model), kind: "class", node, iri, group });
}

/** Link two nodes. `to` null makes a new variable, named after the predicate, beside `from`. */
export function addLink(
  model: BuilderModel,
  from: string,
  to: string | null,
  predicate: PredicateTerm | null,
  group: string = REQUIRED,
  at?: { x: number; y: number },
): { model: BuilderModel; id: string; to: string } {
  let next = model;
  let target = to;
  if (target === null) {
    const source = nodeById(model, from);
    const wish = predicate?.kind === "iri" ? nameFromIri(predicate.iri) : "value";
    const spot = at ?? { x: (source?.x ?? 40) + SPACING_X, y: source?.y ?? 40 };
    const taken = takenNames(model);
    if (predicate?.kind === "variable") taken.add(predicate.name);
    const added = addNode(model, { kind: "variable", name: availableName(taken, wish) }, spot);
    next = added.model;
    target = added.id;
  }
  const id = newId(next);
  next = insertStatement(next, { id, kind: "link", from, to: target, predicate, group });
  if (predicate?.kind === "variable") next = withColumn(next, predicate.name);
  return { model: next, id, to: target };
}

export function removeNode(model: BuilderModel, id: string): BuilderModel {
  return tidy({
    ...model,
    nodes: model.nodes.filter((n) => n.id !== id),
    statements: model.statements.filter((s) =>
      s.kind === "class" ? s.node !== id : s.from !== id && s.to !== id,
    ),
  });
}

export function removeStatement(model: BuilderModel, id: string): BuilderModel {
  return tidy({ ...model, statements: model.statements.filter((s) => s.id !== id) });
}

export function updateStatement(
  model: BuilderModel,
  id: string,
  change: { group?: string; predicate?: PredicateTerm; reverse?: boolean },
): BuilderModel {
  const statements = model.statements.map((s): Statement => {
    if (s.id !== id) return s;
    const group = change.group ?? s.group;
    if (s.kind === "class") return { ...s, group };
    const ends = change.reverse ? { from: s.to, to: s.from } : {};
    return { ...s, ...ends, group, predicate: change.predicate ?? s.predicate };
  });
  const next = tidy({ ...model, statements });
  return change.predicate?.kind === "variable" ? withColumn(next, change.predicate.name) : next;
}

/** Rename a variable everywhere it is used. */
export function renameVariable(model: BuilderModel, from: string, to: string): BuilderModel {
  const name = (n: string) => (n === from ? to : n);
  return {
    ...model,
    nodes: model.nodes.map((n) =>
      n.term.kind === "variable" ? { ...n, term: { ...n.term, name: name(n.term.name) } } : n,
    ),
    statements: model.statements.map((s) =>
      s.kind === "link" && s.predicate?.kind === "variable"
        ? { ...s, predicate: { ...s.predicate, name: name(s.predicate.name) } }
        : s,
    ),
    filters: model.filters.map((f) => ({ ...f, variable: name(f.variable) })),
    columns: model.columns.map(name),
    groupBy: model.groupBy.map(name),
    aggregates: model.aggregates.map((a) => ({
      ...a,
      variable: a.variable === null ? null : name(a.variable),
      alias: name(a.alias),
    })),
    orderBy: model.orderBy.map((k) => ({ ...k, variable: name(k.variable) })),
  };
}

/** Give a node another term. A variable renamed keeps its filters, columns and sorting. */
export function setNodeTerm(model: BuilderModel, id: string, term: NodeTerm): BuilderModel {
  const old = nodeById(model, id)?.term;
  if (old?.kind === "variable" && term.kind === "variable") {
    return renameVariable(model, old.name, term.name);
  }
  const nodes = model.nodes.map((n) => (n.id === id ? { ...n, term } : n));
  const next = tidy({ ...model, nodes });
  return term.kind === "variable" ? withColumn(next, term.name) : next;
}

export function moveNode(model: BuilderModel, id: string, to: { x: number; y: number }): BuilderModel {
  const at = { x: Math.max(0, Math.round(to.x)), y: Math.max(0, Math.round(to.y)) };
  return { ...model, nodes: model.nodes.map((n) => (n.id === id ? { ...n, ...at } : n)) };
}

export function addFilter(
  model: BuilderModel,
  variable: string,
  condition: Condition,
  group: string = REQUIRED,
): BuilderModel {
  return { ...model, filters: [...model.filters, { id: newId(model), variable, condition, group }] };
}

/** Move a statement to a new optional part, or to the first branch of a new either/or part. */
export function moveToNewGroup(model: BuilderModel, statement: string, kind: BuilderGroup["kind"]): BuilderModel {
  const added = addGroup(model, kind);
  return updateStatement(added.model, statement, { group: added.id });
}

export function addBranch(model: BuilderModel, union: string): BuilderModel {
  const branch = newId(model);
  return {
    ...model,
    groups: model.groups.map((g) =>
      g.id === union && g.kind === "union" ? { ...g, branches: [...g.branches, branch] } : g,
    ),
  };
}

export function updateFilter(
  model: BuilderModel,
  id: string,
  change: Partial<Pick<BuilderFilter, "condition" | "group">>,
): BuilderModel {
  return { ...model, filters: model.filters.map((f) => (f.id === id ? { ...f, ...change } : f)) };
}

export function removeFilter(model: BuilderModel, id: string): BuilderModel {
  return { ...model, filters: model.filters.filter((f) => f.id !== id) };
}

/** A new, empty group. A group only stays while a statement is in it. */
export function addGroup(model: BuilderModel, kind: BuilderGroup["kind"]): { model: BuilderModel; id: string } {
  const id = newId(model);
  if (kind === "optional") {
    return { model: { ...model, groups: [...model.groups, { id, kind }] }, id };
  }
  const n = Number(id.slice(1));
  const branches = [`i${n + 1}`, `i${n + 2}`];
  return { model: { ...model, groups: [...model.groups, { id, kind, branches }] }, id: branches[0] };
}

/** Remove a group; what was in it becomes required. `id` is an optional or a union (not a branch). */
export function removeGroup(model: BuilderModel, id: string): BuilderModel {
  const group = model.groups.find((g) => g.id === id);
  if (!group) return model;
  const gone = new Set(group.kind === "union" ? group.branches : [group.id]);
  const moved = <T extends { group: string }>(item: T): T =>
    gone.has(item.group) ? { ...item, group: REQUIRED } : item;
  return {
    ...model,
    groups: model.groups.filter((g) => g.id !== id),
    statements: model.statements.map(moved),
    filters: model.filters.map(moved),
  };
}

/** Change options, dropping sort keys the new options no longer offer. */
export function setOptions(
  model: BuilderModel,
  options: Partial<
    Pick<BuilderModel, "graph" | "distinct" | "columns" | "groupBy" | "aggregates" | "orderBy" | "limit">
  >,
): BuilderModel {
  return tidy({ ...model, ...options });
}

export function addAggregate(model: BuilderModel, fn: AggregateFunction, variable: string | null): BuilderModel {
  const wish = variable === null ? "rows" : `${fn.toLowerCase()}_${variable}`;
  const aggregate = { id: newId(model), fn, distinct: false, variable, alias: freeName(model, wish) };
  return setOptions(model, { aggregates: [...model.aggregates, aggregate] });
}

/** Rename an aggregate's column, and the sort keys that use it. */
export function renameAlias(model: BuilderModel, id: string, alias: string): BuilderModel {
  const old = model.aggregates.find((a) => a.id === id)?.alias;
  return {
    ...model,
    aggregates: model.aggregates.map((a) => (a.id === id ? { ...a, alias } : a)),
    orderBy: model.orderBy.map((k) => (k.variable === old ? { ...k, variable: alias } : k)),
  };
}

/** The classes stated for a node, any group. */
export function classesOf(model: BuilderModel, node: string): string[] {
  return model.statements.flatMap((s) => (s.kind === "class" && s.node === node ? [s.iri] : []));
}
