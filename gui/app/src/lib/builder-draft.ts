// (#2700) The builder's draft as the workspace stores it. The workspace keeps it as opaque text;
// this file owns its version and checks every field, because the record may have been written by
// another version of the app or edited by hand.

import {
  AGGREGATE_FUNCTIONS,
  COMPARE_OPERATORS,
  emptyModel,
  REQUIRED,
  type Aggregate,
  type BuilderFilter,
  type BuilderGroup,
  type BuilderModel,
  type BuilderNode,
  type Condition,
  type LiteralValue,
  type NodeTerm,
  type OrderKey,
  type PredicateTerm,
  type Statement,
} from "./builder-model.js";

const VERSION = 1;

export interface BuilderContent {
  model: BuilderModel;
  /** The user's own query text; null while the text is generated from the model. */
  text: string | null;
}

/** The text to store, or undefined when there is nothing to keep. */
export function serializeDraft({ model, text }: BuilderContent): string | undefined {
  if (text === null && JSON.stringify(model) === JSON.stringify(emptyModel())) return undefined;
  return JSON.stringify({ version: VERSION, model, text });
}

/** The stored draft; an empty canvas when there is none; null when it cannot be read whole. */
export function parseDraft(draft: string | undefined): BuilderContent | null {
  if (draft === undefined) return { model: emptyModel(), text: null };
  try {
    const value = record(JSON.parse(draft));
    if (value.version !== VERSION) return null;
    return { model: readModel(record(value.model)), text: value.text === null ? null : string(value.text) };
  } catch {
    return null;
  }
}

// Readers throw on anything unexpected: half a draft would be a different query.

type Fields = Record<string, unknown>;

function bad(): never {
  throw new Error("not a builder draft");
}

function record(value: unknown): Fields {
  return typeof value === "object" && value !== null && !Array.isArray(value) ? (value as Fields) : bad();
}
const string = (value: unknown): string => (typeof value === "string" ? value : bad());
const boolean = (value: unknown): boolean => (typeof value === "boolean" ? value : bad());
const number = (value: unknown): number =>
  typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : bad();
const list = <T>(value: unknown, read: (item: unknown) => T): T[] =>
  Array.isArray(value) ? value.map(read) : bad();
const oneOf = <T extends string>(value: unknown, options: readonly T[]): T =>
  options.find((o) => o === value) ?? bad();

function readLiteral(v: Fields): LiteralValue {
  return {
    value: string(v.value),
    ...(v.datatype === undefined ? {} : { datatype: string(v.datatype) }),
    ...(v.language === undefined ? {} : { language: string(v.language) }),
  };
}

function readTerm(value: unknown): NodeTerm {
  const v = record(value);
  switch (v.kind) {
    case "variable":
      return { kind: "variable", name: string(v.name) };
    case "iri":
      return { kind: "iri", iri: string(v.iri) };
    case "literal":
      return { kind: "literal", ...readLiteral(v) };
    default:
      return bad();
  }
}

function readPredicate(value: unknown): PredicateTerm | null {
  if (value === null) return null;
  const term = readTerm(value);
  return term.kind === "literal" ? bad() : term;
}

function readCondition(value: unknown): Condition {
  const v = record(value);
  switch (v.kind) {
    case "compare": {
      const term = readTerm(v.value);
      if (term.kind === "variable") return bad();
      return { kind: "compare", operator: oneOf(v.operator, COMPARE_OPERATORS), value: term };
    }
    case "text":
      return {
        kind: "text",
        match: oneOf(v.match, ["contains", "starts", "ends"]),
        text: string(v.text),
        ignoreCase: boolean(v.ignoreCase),
      };
    case "language":
      return { kind: "language", range: string(v.range) };
    case "datatype":
      return { kind: "datatype", iri: string(v.iri) };
    case "bound":
      return { kind: "bound", present: boolean(v.present) };
    default:
      return bad();
  }
}

function readModel(v: Fields): BuilderModel {
  const nodes = list(v.nodes, (item): BuilderNode => {
    const n = record(item);
    return { id: string(n.id), term: readTerm(n.term), x: number(n.x), y: number(n.y) };
  });
  const groups = list(v.groups, (item): BuilderGroup => {
    const g = record(item);
    const id = string(g.id);
    if (oneOf(g.kind, ["optional", "union"]) === "optional") return { id, kind: "optional" };
    const branches = list(g.branches, string);
    return branches.length >= 2 ? { id, kind: "union", branches } : bad();
  });

  const nodeIds = new Set(nodes.map((n) => n.id));
  const groupIds = new Set([REQUIRED, ...groups.flatMap((g) => (g.kind === "union" ? g.branches : [g.id]))]);
  const nodeId = (value: unknown) => (nodeIds.has(string(value)) ? string(value) : bad());
  const groupId = (value: unknown) => (groupIds.has(string(value)) ? string(value) : bad());

  const statements = list(v.statements, (item): Statement => {
    const s = record(item);
    const id = string(s.id);
    const group = groupId(s.group);
    if (oneOf(s.kind, ["class", "link"]) === "class") {
      return { id, kind: "class", node: nodeId(s.node), iri: string(s.iri), group };
    }
    return { id, kind: "link", from: nodeId(s.from), to: nodeId(s.to), predicate: readPredicate(s.predicate), group };
  });
  const filters = list(v.filters, (item): BuilderFilter => {
    const f = record(item);
    return {
      id: string(f.id),
      variable: string(f.variable),
      condition: readCondition(f.condition),
      group: groupId(f.group),
    };
  });
  const aggregates = list(v.aggregates, (item): Aggregate => {
    const a = record(item);
    return {
      id: string(a.id),
      fn: oneOf(a.fn, AGGREGATE_FUNCTIONS),
      distinct: boolean(a.distinct),
      variable: a.variable === null ? null : string(a.variable),
      alias: string(a.alias),
    };
  });
  const ids = [nodes, statements, filters, aggregates].flatMap((items) => items.map((i) => i.id));
  ids.push(REQUIRED);
  for (const group of groups) {
    ids.push(group.id);
    if (group.kind === "union") ids.push(...group.branches);
  }
  if (new Set(ids).size !== ids.length) return bad();

  return {
    nodes,
    statements,
    filters,
    groups,
    graph: v.graph === null ? null : string(v.graph),
    distinct: boolean(v.distinct),
    columns: list(v.columns, string),
    groupBy: list(v.groupBy, string),
    aggregates,
    orderBy: list(v.orderBy, (item): OrderKey => {
      const k = record(item);
      return { variable: string(k.variable), descending: boolean(k.descending) };
    }),
    limit: v.limit === null ? null : number(v.limit),
    prefixes: list(v.prefixes, (item) => {
      const p = record(item);
      return { prefix: string(p.prefix), iri: string(p.iri) };
    }),
  };
}
