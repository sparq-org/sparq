// (#2700) Writes a builder model as SPARQL. Pure and stable: the same model always gives the
// same text, and node positions never matter.
//
// Every query it writes parses. Whatever cannot be written (a link without a predicate, an IRI
// SPARQL cannot express, a number that is not one) is left out and reported in `omitted`, so the
// text shown is always exactly what runs and the difference from the canvas is never silent.
// Terms are written by `termToNTriples`, which escapes or throws; names are checked against the
// grammar. No value can therefore end its token early and change the shape of the query.

import {
  COMMON_PREFIXES,
  isLangTag,
  isWritableIri,
  isWritablePrefixBinding,
  renderPrefixLines,
  termToNTriples,
  type PrefixBinding,
} from "@sparq/client";

import {
  isSummary,
  isVariableName,
  REQUIRED,
  type Aggregate,
  type BuilderFilter,
  type BuilderModel,
  type Condition,
  type LiteralValue,
  type NodeTerm,
  type Statement,
} from "./builder-model.js";
import { iriToken, RDF_TYPE, stringToken } from "./explore-query.js";

export const XSD = "http://www.w3.org/2001/XMLSchema#";

export interface BuilderNote {
  message: string;
  /** The nodes, statements, filters, groups or aggregates it is about. */
  items?: string[];
}

export interface GeneratedQuery {
  text: string;
  /** The result columns, in order. */
  columns: string[];
  /** Parts of the canvas that are not in the text, and why. */
  omitted: BuilderNote[];
  /** Parts that are in the text and may not do what one expects. */
  notes: BuilderNote[];
  /** False while the text holds no pattern, when running it would say nothing. */
  hasPattern: boolean;
}

// ── Terms ───────────────────────────────────────────────────────────────────────────────────

// RFC 3987 as the engine's parser applies it. `isWritableIri` alone is not enough: it only
// rules out characters that end the token, and the parser also rejects `%zz` or `a[1]`.
const UCS =
  "\\u{A0}-\\u{D7FF}\\u{F900}-\\u{FDCF}\\u{FDF0}-\\u{FFEF}" +
  Array.from({ length: 13 }, (_, i) => `\\u{${(i + 1).toString(16)}0000}-\\u{${(i + 1).toString(16)}FFFD}`).join("") +
  "\\u{E1000}-\\u{EFFFD}";
const PCT = "%[0-9A-Fa-f]{2}";
const REG = `[A-Za-z0-9\\-._~!$&'()*+,;=${UCS}]|${PCT}`;
const PCHAR = `[A-Za-z0-9\\-._~!$&'()*+,;=:@${UCS}]|${PCT}`;
const ABSOLUTE_IRI = new RegExp(
  `^[A-Za-z][A-Za-z0-9+\\-.]*:` +
    `(?://(?:(?:${REG}|:)*@)?(?:${REG})*(?::[0-9]*)?(?:/(?:${PCHAR}|/)*)?|(?!//)(?:${PCHAR}|/)*)` +
    `(?:\\?(?:${PCHAR}|[/?])*)?(?:#(?:${PCHAR}|[/?])*)?$`,
  "u",
);

/** Whether a query can name this IRI. Only full IRIs: a query here has no base to resolve one. */
export function isQueryIri(iri: string): boolean {
  return isWritableIri(iri) && ABSOLUTE_IRI.test(iri);
}

/** Local names written after a prefix. A safe part of what SPARQL allows; the rest stays full. */
const LOCAL_NAME = /^[A-Za-z0-9_](?:-*[A-Za-z0-9_])*$/;

class TermWriter {
  private readonly bindings: PrefixBinding[];
  private readonly used = new Set<PrefixBinding>();

  constructor(own: readonly PrefixBinding[]) {
    const labels = new Set<string>();
    this.bindings = [...own, ...COMMON_PREFIXES].filter((b) => {
      if (labels.has(b.prefix) || !isWritablePrefixBinding(b) || !isQueryIri(b.iri)) return false;
      labels.add(b.prefix);
      return true;
    });
  }

  iri(iri: string): string {
    if (!isQueryIri(iri)) throw new Error(`SPARQL cannot name the IRI ${JSON.stringify(iri)}`);
    for (const binding of this.bindings) {
      if (iri.startsWith(binding.iri) && LOCAL_NAME.test(iri.slice(binding.iri.length))) {
        this.used.add(binding);
        return `${binding.prefix}:${iri.slice(binding.iri.length)}`;
      }
    }
    return iriToken(iri);
  }

  literal({ value, datatype, language }: LiteralValue): string {
    if (language !== undefined) {
      return termToNTriples({ type: "literal", value, "xml:lang": language });
    }
    if (datatype === undefined || datatype === `${XSD}string`) return stringToken(value);
    // The short forms SPARQL reads as exactly these terms.
    if (datatype === `${XSD}integer` && /^-?[0-9]+$/.test(value)) return value;
    if (datatype === `${XSD}decimal` && /^-?[0-9]+\.[0-9]+$/.test(value)) return value;
    if (datatype === `${XSD}boolean` && /^(?:true|false)$/.test(value)) return value;
    return `${stringToken(value)}^^${this.iri(datatype)}`;
  }

  prologue(): string {
    const lines = renderPrefixLines(this.bindings.filter((b) => this.used.has(b)));
    return lines === "" ? "" : `${lines}\n\n`;
  }
}

const variable = (name: string) => `?${name}`;

/** The reason a literal cannot be written, or null. */
export function literalProblem({ value, datatype, language }: LiteralValue): string | null {
  if (language !== undefined && !isLangTag(language)) {
    return language === "" ? "it has no language tag" : `“${language}” is not a language tag`;
  }
  if (datatype !== undefined && !isQueryIri(datatype)) return "its datatype is not a full IRI";
  try {
    stringToken(value);
    return null;
  } catch {
    return "its text holds half of a character pair, which no query can hold";
  }
}

/** The reason a term cannot be written, or null. */
export function termProblem(term: NodeTerm): string | null {
  switch (term.kind) {
    case "variable":
      return isVariableName(term.name) ? null : `“${term.name}” is not a variable name`;
    case "iri":
      return isQueryIri(term.iri) ? null : `SPARQL cannot name the IRI “${term.iri}”`;
    case "literal":
      return literalProblem(term);
  }
}

// Lexical forms of the datatypes the filter form offers. A filter on a malformed value would
// silently match nothing, so it is reported instead of written.
const LEXICAL: Record<string, { pattern: RegExp; name: string }> = {
  integer: { pattern: /^[+-]?[0-9]+$/, name: "a whole number" },
  decimal: { pattern: /^[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)$/, name: "a decimal number" },
  double: {
    pattern: /^(?:[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?|[+-]?INF|NaN)$/,
    name: "a number",
  },
  boolean: { pattern: /^(?:true|false|0|1)$/, name: "true or false" },
  date: { pattern: /^-?[0-9]{4,}-(?:0[1-9]|1[0-2])-(?:0[1-9]|[12][0-9]|3[01])(?:Z|[+-][0-9]{2}:[0-9]{2})?$/, name: "a date like 2024-05-31" },
  dateTime: {
    pattern:
      /^-?[0-9]{4,}-(?:0[1-9]|1[0-2])-(?:0[1-9]|[12][0-9]|3[01])T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?(?:Z|[+-][0-9]{2}:[0-9]{2})?$/,
    name: "a date and time like 2024-05-31T12:00:00Z",
  },
};

/** The reason a condition cannot be written, or null. */
export function conditionProblem(condition: Condition): string | null {
  switch (condition.kind) {
    case "bound":
      return null;
    case "text":
      if (condition.text === "") return "it has no text yet";
      return literalProblem({ value: condition.text });
    case "language":
      if (condition.range === "") return "it has no language yet";
      return condition.range === "*" || isLangTag(condition.range)
        ? null
        : `“${condition.range}” is not a language`;
    case "datatype":
      if (condition.iri === "") return "it has no datatype yet";
      return isQueryIri(condition.iri) ? null : "the datatype is not a full IRI";
    case "compare": {
      const { operator, value } = condition;
      if (value.kind === "iri") {
        if (value.iri === "") return "it has no value yet";
        if (operator !== "=" && operator !== "!=") return "IRIs can only be equal or not equal";
        return termProblem(value);
      }
      const problem = literalProblem(value);
      if (problem !== null) return problem;
      if (value.datatype?.startsWith(XSD)) {
        const lexical = LEXICAL[value.datatype.slice(XSD.length)];
        if (lexical && value.value === "") return "it has no value yet";
        if (lexical && !lexical.pattern.test(value.value)) return `“${value.value}” is not ${lexical.name}`;
      }
      return null;
    }
  }
}

const TEXT_FUNCTION = { contains: "CONTAINS", starts: "STRSTARTS", ends: "STRENDS" } as const;

function conditionToken(writer: TermWriter, name: string, condition: Condition): string {
  const v = variable(name);
  switch (condition.kind) {
    case "bound":
      return `${condition.present ? "" : "!"}BOUND(${v})`;
    case "text": {
      const text = stringToken(condition.text);
      const [subject, wanted] = condition.ignoreCase
        ? [`LCASE(STR(${v}))`, `LCASE(${text})`]
        : [`STR(${v})`, text];
      return `${TEXT_FUNCTION[condition.match]}(${subject}, ${wanted})`;
    }
    case "language":
      return `LANGMATCHES(LANG(${v}), ${stringToken(condition.range)})`;
    case "datatype":
      return `DATATYPE(${v}) = ${writer.iri(condition.iri)}`;
    case "compare": {
      const { value } = condition;
      const token = value.kind === "iri" ? writer.iri(value.iri) : writer.literal(value);
      return `${v} ${condition.operator} ${token}`;
    }
  }
}

// ── Query ───────────────────────────────────────────────────────────────────────────────────

/** The group that is safe to write, line by line, and the variables it can bind. */
interface WrittenGroup {
  lines: string[];
  variables: Set<string>;
}

/** The reason a statement between nodes that can be written cannot itself be, or null. */
function statementProblem(s: Statement, from: NodeTerm, to: NodeTerm): string | null {
  if (from.kind === "literal") return `${termLabel(from)} is a literal value, so nothing can be said about it.`;
  if (s.kind === "class") return isQueryIri(s.iri) ? null : `SPARQL cannot name the class “${s.iri}”.`;
  if (s.predicate === null) return `The link from ${termLabel(from)} to ${termLabel(to)} has no predicate yet.`;
  if (s.predicate.kind === "variable") {
    return isVariableName(s.predicate.name) ? null : `“${s.predicate.name}” is not a variable name.`;
  }
  return isQueryIri(s.predicate.iri) ? null : `SPARQL cannot name the predicate “${s.predicate.iri}”.`;
}

export function generateQuery(model: BuilderModel): GeneratedQuery {
  const writer = new TermWriter(model.prefixes);
  const omitted: BuilderNote[] = [];
  const notes: BuilderNote[] = [];
  const nodes = new Map(model.nodes.map((n) => [n.id, n]));

  const nodeProblems = new Map<string, string>();
  for (const node of model.nodes) {
    const problem = termProblem(node.term);
    if (problem === null) continue;
    nodeProblems.set(node.id, problem);
    omitted.push({ items: [node.id], message: `${termLabel(node.term)}: ${problem}.` });
  }

  const known = new Set([
    REQUIRED,
    ...model.groups.flatMap((g) => (g.kind === "union" ? g.branches : [g.id])),
  ]);
  /** The items of one group. An item whose group is gone still counts: it is required. */
  const inGroup = <T extends { group: string }>(items: readonly T[], id: string) =>
    items.filter((item) => (known.has(item.group) ? item.group : REQUIRED) === id);

  const statements = model.statements.filter((s) => {
    const ends = (s.kind === "class" ? [s.node] : [s.from, s.to]).map((id) => nodes.get(id));
    // A node that cannot be written is already reported once, whatever is attached to it.
    if (ends.some((n) => n === undefined || nodeProblems.has(n.id))) return false;
    const problem = statementProblem(s, ends[0]!.term, ends.at(-1)!.term);
    if (problem !== null) omitted.push({ items: [s.id], message: problem });
    return problem === null;
  });

  const connected = new VariableParts();
  const writeGroup = (id: string): WrittenGroup => {
    const group: WrittenGroup = { lines: [], variables: new Set() };
    for (const s of inGroup(statements, id)) {
      const variables: string[] = [];
      const token = (term: NodeTerm) => {
        if (term.kind === "literal") return writer.literal(term);
        if (term.kind === "iri") return writer.iri(term.iri);
        variables.push(term.name);
        return variable(term.name);
      };
      const node = (nodeId: string) => token(nodes.get(nodeId)!.term);
      if (s.kind === "class") {
        group.lines.push(`${node(s.node)} a ${writer.iri(s.iri)} .`);
      } else {
        const predicate = s.predicate!;
        const verb = predicate.kind === "iri" && predicate.iri === RDF_TYPE ? "a" : token(predicate);
        group.lines.push(`${node(s.from)} ${verb} ${node(s.to)} .`);
      }
      variables.forEach((v) => group.variables.add(v));
      connected.join(variables);
    }
    return group;
  };

  const required = writeGroup(REQUIRED);
  const inScope = new Set(required.variables);
  const seeAll = (vars: Iterable<string>) => {
    for (const v of vars) inScope.add(v);
  };

  const writeFilters = (filters: BuilderFilter[], scope: ReadonlySet<string>): string[] =>
    filters.flatMap((f) => {
      const problem = conditionProblem(f.condition);
      const about = `The filter on ?${f.variable}`;
      if (problem !== null) {
        omitted.push({ items: [f.id], message: `${about} is not used: ${problem}.` });
        return [];
      }
      if (!isVariableName(f.variable) || !scope.has(f.variable)) {
        omitted.push({ items: [f.id], message: `${about} is not used: that part of the query does not mention ?${f.variable}.` });
        return [];
      }
      return [`FILTER(${conditionToken(writer, f.variable, f.condition)})`];
    });

  const body = [...required.lines];
  const sometimes = new Set<string>();
  let unions = 0;
  for (const group of model.groups) {
    if (group.kind !== "union") continue;
    unions++;
    if (group.branches.length < 2 || group.branches.some((id) => inGroup(statements, id).length === 0)) {
      const dropped = group.branches.flatMap((id) => inGroup(statements, id).map((s) => s.id));
      omitted.push({ items: [group.id, ...dropped], message: `Either/or ${unions} is not used: every branch needs at least one statement.` });
      continue;
    }
    const branches = group.branches.map((id) => ({ id, ...writeGroup(id) }));
    branches.forEach((branch, i) => {
      body.push(i === 0 ? "{" : "} UNION {");
      body.push(...indent([...branch.lines, ...writeFilters(inGroup(model.filters, branch.id), branch.variables)]));
      for (const v of branch.variables) {
        if (!required.variables.has(v) && !branches.every((b) => b.variables.has(v))) sometimes.add(v);
      }
    });
    body.push("}");
    branches.forEach((b) => seeAll(b.variables));
  }
  let optionals = 0;
  for (const group of model.groups) {
    if (group.kind !== "optional") continue;
    optionals++;
    if (inGroup(statements, group.id).length === 0) {
      omitted.push({ items: [group.id], message: `Optional ${optionals} is not used: it has no statement.` });
      continue;
    }
    const { lines, variables } = writeGroup(group.id);
    for (const v of variables) if (!inScope.has(v)) sometimes.add(v);
    // A filter in an OPTIONAL sees what comes before it as well.
    seeAll(variables);
    body.push("OPTIONAL {", ...indent([...lines, ...writeFilters(inGroup(model.filters, group.id), inScope)]), "}");
  }
  const outer = inGroup(model.filters, REQUIRED);
  body.push(...writeFilters(outer, inScope));
  for (const f of outer) {
    if (sometimes.has(f.variable) && f.condition.kind !== "bound" && conditionProblem(f.condition) === null) {
      notes.push({ items: [f.id], message: `The filter on ?${f.variable} also drops results where ?${f.variable} is missing.` });
    }
  }

  for (const node of model.nodes) {
    if (nodeProblems.has(node.id)) continue;
    const used = model.statements.some((s) =>
      s.kind === "class" ? s.node === node.id : s.from === node.id || s.to === node.id,
    );
    if (!used) {
      omitted.push({ items: [node.id], message: `${termLabel(node.term)} is not used yet: give it a class or link it.` });
    }
  }
  if (connected.parts() > 1) {
    notes.push({
      message: "Some parts share no variable. The query pairs every match of one part with every match of the others.",
    });
  }

  const head = writeHead(model, inScope, omitted);
  const graph = model.graph;
  let where = body;
  if (graph !== null && isQueryIri(graph)) {
    where = [`GRAPH ${writer.iri(graph)} {`, ...indent(body), "}"];
  } else if (graph !== null) {
    omitted.push({ message: `The graph is not used: SPARQL cannot name “${graph}”.` });
  }
  const text = [`${head.select} WHERE {`, ...indent(where), "}", ...head.modifiers].join("\n");
  return {
    text: writer.prologue() + text,
    columns: head.columns,
    omitted,
    notes,
    hasPattern: inScope.size > 0 || body.length > 0,
  };
}

function writeHead(
  model: BuilderModel,
  inScope: ReadonlySet<string>,
  omitted: BuilderNote[],
): { select: string; columns: string[]; modifiers: string[] } {
  const select = model.distinct ? "SELECT DISTINCT" : "SELECT";
  const modifiers: string[] = [];
  let columns: string[];
  let shown: string;
  let sortable: ReadonlySet<string>;

  const keys = unique(model.groupBy).filter((name) => inScope.has(name));
  for (const name of unique(model.groupBy)) {
    if (!inScope.has(name)) omitted.push({ message: `Grouping by ?${name} is not used: the query does not mention it.` });
  }
  const aggregates: Aggregate[] = [];
  const aliases = new Set<string>();
  for (const a of model.aggregates) {
    const why = !isVariableName(a.alias)
      ? `“${a.alias}” is not a column name`
      : inScope.has(a.alias) || aliases.has(a.alias)
        ? `?${a.alias} is already used`
        : a.variable === null && a.fn !== "COUNT"
          ? `${a.fn} needs a variable`
          : a.variable !== null && !inScope.has(a.variable)
            ? `the query does not mention ?${a.variable}`
            : null;
    if (why !== null) {
      omitted.push({ items: [a.id], message: `The ${a.fn} column is not used: ${why}.` });
      continue;
    }
    aliases.add(a.alias);
    aggregates.push(a);
  }

  if (isSummary(model) && keys.length + aggregates.length > 0) {
    columns = [...keys, ...aggregates.map((a) => a.alias)];
    shown = [
      ...keys.map(variable),
      ...aggregates.map((a) => {
        const of = a.variable === null ? "*" : variable(a.variable);
        return `(${a.fn}(${a.distinct ? "DISTINCT " : ""}${of}) AS ${variable(a.alias)})`;
      }),
    ].join(" ");
    if (keys.length > 0) modifiers.push(`GROUP BY ${keys.map(variable).join(" ")}`);
    sortable = new Set(columns);
  } else {
    columns = unique(model.columns).filter((name) => inScope.has(name));
    if (columns.length === 0) {
      columns = [...inScope];
      if (columns.length > 0) {
        omitted.push({ message: "No column is chosen, so every variable is shown." });
      }
    }
    shown = columns.length === 0 ? "*" : columns.map(variable).join(" ");
    sortable = inScope;
  }

  const sorted = new Set<string>();
  const order: string[] = [];
  for (const { variable: name, descending } of model.orderBy) {
    if (sorted.has(name)) continue;
    sorted.add(name);
    if (sortable.has(name)) order.push(descending ? `DESC(${variable(name)})` : variable(name));
    else omitted.push({ message: `Sorting by ?${name} is not used: the results do not have it.` });
  }
  if (order.length > 0) modifiers.push(`ORDER BY ${order.join(" ")}`);
  if (model.limit !== null) {
    if (Number.isSafeInteger(model.limit) && model.limit >= 0) modifiers.push(`LIMIT ${model.limit}`);
    else omitted.push({ message: "The limit is not used: it is not a whole number." });
  }
  return { select: `${select} ${shown}`, columns, modifiers };
}

/** A term as the builder names it in lists and messages. */
export function termLabel(term: NodeTerm): string {
  switch (term.kind) {
    case "variable":
      return `?${term.name}`;
    case "iri":
      return shortIri(term.iri);
    case "literal":
      return `“${term.value}”${term.language ? ` @${term.language}` : ""}`;
  }
}

/**
 * Typed or pasted text as an IRI: `<…>`, or a name with one of the query's `own` prefixes or a
 * common one. The own ones win, as they do in the query.
 */
export function iriFromText(text: string, own: readonly PrefixBinding[]): string {
  const trimmed = text.trim();
  const full = /^<(.*)>$/.exec(trimmed);
  if (full) return full[1];
  const colon = trimmed.indexOf(":");
  const local = trimmed.slice(colon + 1);
  if (colon < 0 || local.startsWith("//")) return trimmed;
  const known = [...own, ...COMMON_PREFIXES].find((p) => p.prefix === trimmed.slice(0, colon));
  return known ? known.iri + local : trimmed;
}

/** An IRI as the query writes it: shortened only when the prefixed name is exact. */
export function shortIri(iri: string): string {
  for (const { prefix, iri: ns } of COMMON_PREFIXES) {
    if (iri.startsWith(ns) && LOCAL_NAME.test(iri.slice(ns.length))) return `${prefix}:${iri.slice(ns.length)}`;
  }
  return iri;
}

const indent = (lines: readonly string[]) => lines.map((line) => `  ${line}`);
const unique = <T>(items: readonly T[]) => [...new Set(items)];

/** Counts the separate parts of a pattern: statements belong together when they share a variable. */
class VariableParts {
  private groups: Set<string>[] = [];

  join(variables: readonly string[]): void {
    if (variables.length === 0) return;
    const merged = new Set(variables);
    const rest: Set<string>[] = [];
    for (const group of this.groups) {
      if (variables.some((v) => group.has(v))) group.forEach((v) => merged.add(v));
      else rest.push(group);
    }
    this.groups = [...rest, merged];
  }

  parts(): number {
    return this.groups.length;
  }
}
