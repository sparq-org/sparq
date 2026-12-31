// Graph lenses: a named set of SPARQL queries that decide what the Graph view shows. This file
// is the pure part: the model, validation, import / export, and putting terms into a query.
//
// A lens can come from someone else, so it is untrusted. Two rules hold for every lens query:
//   * it is a read-only form, checked on the exact text that runs. The engine's query entry
//     points also reject updates, so this check is not the only guard;
//   * the terms it works on are written by the shared N-Triples term writer into a `VALUES`
//     block, never pasted in as raw text.
// A SERVICE clause is allowed, because `run()` sends such a query to the desktop's native engine
// under the workspace's allowlist, and refuses it in the browser.

import {
  termToNTriples,
  type RdfTerm,
  type SparqlTerm,
  type SparqlAtomicTerm,
} from "@sparq/client";

import { queryUsesService } from "./federation.js";
import { unescapeNT } from "./inferred-facts.js";
import { blankLiteralsCommentsAndIris, classifyQuery, prologueEnd } from "./query-form.js";

export type LensSlot = "start" | "expand" | "nodes" | "edges" | "panel";
export type LensQueries = Record<LensSlot, string>;

export interface GraphLens extends LensQueries {
  id: string;
  name: string;
}

export interface LensSlotInfo {
  slot: LensSlot;
  title: string;
  /** What the query must return and which variable is filled in. */
  help: string;
  required: boolean;
  /** The variable the app binds, or null when the query runs as written. */
  binds: "node" | "edge" | null;
}

export const LENS_SLOTS: readonly LensSlotInfo[] = [
  {
    slot: "start",
    title: "Start",
    help: "CONSTRUCT or DESCRIBE. Returns the graph the lens opens with.",
    required: true,
    binds: null,
  },
  {
    slot: "expand",
    title: "Expand a node",
    help: "CONSTRUCT { … } WHERE { … }. Runs when a node is opened, with ?node set to it.",
    required: true,
    binds: "node",
  },
  {
    slot: "nodes",
    title: "Node style",
    help: "SELECT ?node with any of ?type (colour and shape), ?label and ?rank (a number, for size). ?node is set to the nodes on screen.",
    required: false,
    binds: "node",
  },
  {
    slot: "edges",
    title: "Link style",
    help: "SELECT ?edge with any of ?label and ?rank (a number, for line width). ?edge is set to the properties on screen.",
    required: false,
    binds: "edge",
  },
  {
    slot: "panel",
    title: "Side panel",
    help: "SELECT with any columns. Runs when a node is selected, with ?node set to it.",
    required: false,
    binds: "node",
  },
];

export const MAX_LENS_QUERY_CHARS = 20_000;
export const MAX_LENS_FILE_CHARS = 200_000;
export const MAX_LENS_NAME_CHARS = 80;

const PREFIXES = `PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
`;

/**
 * Ends a WHERE group with `?as ?ap ?ao`: the triple `?d` that the row describes, when the data
 * states it. Otherwise it would be drawn as described only. Without a `?d` the parts are "",
 * which matches nothing, because unbound ones would match everything.
 */
const IF_STATED = `BIND(COALESCE(SUBJECT(?d), "") AS ?d1)
  BIND(COALESCE(PREDICATE(?d), "") AS ?ap)
  BIND(COALESCE(OBJECT(?d), "") AS ?ao)
  OPTIONAL {
    { ?d1 ?ap ?ao BIND(?d1 AS ?as) } UNION { GRAPH ?ag { ?d1 ?ap ?ao } BIND(?d1 AS ?as) }
  }`;

/** How the built-in lens starts: a sample that is easy to take in, not the whole store. */
const START_LINKS = 40;
const START_PLAIN = 10;
const START_DESCRIBED = 20;
export const DEFAULT_LENS_NOTE =
  `This lens starts with a sample: up to ${START_LINKS} links from the default graph, ${START_LINKS} from ` +
  `named graphs, ${START_PLAIN} plain values, and ${START_DESCRIBED} triples that are described but not stated. ` +
  "Open a node for all of its links.";

/**
 * The built-in lens. It assumes nothing about the data: it looks at the default graph and every
 * named graph, prefers links over plain values (the side panel lists those), and falls back to
 * plain values for things that have no links at all.
 */
export const DEFAULT_LENS: GraphLens = {
  id: "default",
  name: "Links around a node",
  start: `${PREFIXES}CONSTRUCT { ?s ?p ?o . ?r ?rp ?ro . ?as ?ap ?ao }
WHERE {
  {
    { SELECT ?s ?p ?o WHERE {
        ?s ?p ?o FILTER(!isLiteral(?o) && ?p != rdf:reifies)
        MINUS { ?s rdf:reifies ?described }
      } LIMIT ${START_LINKS} }
    UNION
    { SELECT ?s ?p ?o WHERE {
        GRAPH ?g { ?s ?p ?o } FILTER(!isLiteral(?o) && ?p != rdf:reifies)
        MINUS { GRAPH ?dg { ?s rdf:reifies ?described } }
      } LIMIT ${START_LINKS} }
    UNION
    # Things that have only plain values.
    { SELECT ?s ?p ?o WHERE {
        ?s ?p ?o MINUS { ?s ?q ?link FILTER(!isLiteral(?link)) }
      } LIMIT ${START_PLAIN} }
    UNION
    # Triples that are described, but not stated.
    { SELECT DISTINCT ?described WHERE {
        { ?x rdf:reifies ?described } UNION { GRAPH ?xg { ?x rdf:reifies ?described } }
        BIND(SUBJECT(?described) AS ?ds) BIND(PREDICATE(?described) AS ?dp) BIND(OBJECT(?described) AS ?do)
        MINUS { ?ds ?dp ?do }
        MINUS { GRAPH ?dg { ?ds ?dp ?do } }
      } LIMIT ${START_DESCRIBED} }
  }
  # What is said about each of these triples.
  BIND(COALESCE(?described, TRIPLE(?s, ?p, ?o)) AS ?t)
  OPTIONAL {
    { ?r rdf:reifies ?t ; ?rp ?ro } UNION { GRAPH ?rg { ?r rdf:reifies ?t ; ?rp ?ro } }
  }
  # The same source can describe other triples, and they may be stated.
  BIND(IF(?rp = rdf:reifies && !sameTerm(?ro, ?t), ?ro, ?none) AS ?d)
  ${IF_STATED}
}`,
  expand: `${PREFIXES}CONSTRUCT { ?node ?p ?o . ?s ?q ?node . ?r ?rp ?ro . ?blank ?bp ?bo . ?as ?ap ?ao }
WHERE {
  { ?node ?p ?o } UNION { GRAPH ?g { ?node ?p ?o } }
  UNION
  { ?s ?q ?node } UNION { GRAPH ?g { ?s ?q ?node } }
  UNION
  # Triples about the node that are described, but perhaps not stated.
  { ?x rdf:reifies <<( ?node ?dp ?do )>> } UNION { GRAPH ?g { ?x rdf:reifies <<( ?node ?dp ?do )>> } }
  UNION
  { ?x rdf:reifies <<( ?ds ?dq ?node )>> } UNION { GRAPH ?g { ?x rdf:reifies <<( ?ds ?dq ?node )>> } }
  # What is said about each of these triples.
  BIND(COALESCE(
    TRIPLE(?node, ?p, ?o), TRIPLE(?s, ?q, ?node), TRIPLE(?node, ?dp, ?do), TRIPLE(?ds, ?dq, ?node)
  ) AS ?t)
  OPTIONAL {
    { ?r rdf:reifies ?t ; ?rp ?ro } UNION { GRAPH ?rg { ?r rdf:reifies ?t ; ?rp ?ro } }
  }
  # A blank node cannot be opened on its own, so show what it holds.
  BIND(COALESCE(?o, ?s, ?do, ?ds) AS ?other)
  BIND(IF(isBlank(?other), ?other, "") AS ?blank)
  OPTIONAL {
    { ?blank ?bp ?bo } UNION { GRAPH ?bg { ?blank ?bp ?bo } }
  }
  # The blank node, and the source or the node, can describe triples that are stated.
  VALUES ?of { 1 2 }
  BIND(IF(?of = 1, IF(?bp = rdf:reifies, ?bo, ?none), COALESCE(
    IF(?rp = rdf:reifies && !sameTerm(?ro, ?t), ?ro, ?none),
    IF(?p = rdf:reifies, ?o, ?none)
  )) AS ?d)
  ${IF_STATED}
  # Plain values are in the side panel, unless they are annotated.
  FILTER(COALESCE(!isLiteral(?o) || BOUND(?r), ?q != rdf:reifies, true))
}`,
  nodes: `${PREFIXES}PREFIX foaf: <http://xmlns.com/foaf/0.1/>
PREFIX schema: <http://schema.org/>
PREFIX skos: <http://www.w3.org/2004/02/skos/core#>
# ?rank is the number of links.
SELECT ?node (MIN(?t) AS ?type) (MIN(?l) AS ?label) (COUNT(?link) AS ?rank)
WHERE {
  { ?node a ?t } UNION { GRAPH ?g { ?node a ?t } }
  UNION { ?node rdfs:label|foaf:name|schema:name|skos:prefLabel ?l }
  UNION { GRAPH ?g { ?node rdfs:label|foaf:name|schema:name|skos:prefLabel ?l } }
  UNION { ?node ?lp ?link FILTER(!isLiteral(?link)) }
  UNION { GRAPH ?g { ?node ?lp ?link } FILTER(!isLiteral(?link)) }
  UNION { ?link ?lq ?node }
  UNION { GRAPH ?g { ?link ?lq ?node } }
}
GROUP BY ?node`,
  edges: `${PREFIXES}SELECT ?edge (MIN(?l) AS ?label)
WHERE {
  { ?edge rdfs:label ?l } UNION { GRAPH ?g { ?edge rdfs:label ?l } }
}
GROUP BY ?edge`,
  panel: `SELECT ?property ?value
WHERE {
  { ?node ?property ?value } UNION { GRAPH ?g { ?node ?property ?value } }
}`,
};

// ---------------------------------------------------------------------------
// Validation.
// ---------------------------------------------------------------------------

const GRAPH_FORMS = ["construct", "describe"];

/** The offset of the `}` that closes the `{` at `open`, or the end of the text. */
function closingBrace(text: string, open: number): number {
  let depth = 0;
  for (let i = open; i < text.length; i += 1) {
    if (text[i] === "{") depth += 1;
    else if (text[i] === "}") depth -= 1;
    if (depth === 0) return i;
  }
  return text.length;
}

/**
 * The offset just after the `{` of the query's outermost WHERE group, or -1. For a CONSTRUCT
 * that is the group after the template; the short form `CONSTRUCT WHERE { … }` has none, because
 * its group may hold triple patterns only. Takes and returns offsets of the blanked-out text.
 */
function whereGroupStart(text: string): number {
  const head = prologueEnd(text);
  const verb = /^(SELECT|CONSTRUCT)\b/i.exec(text.slice(head));
  if (!verb) return -1;
  let from = head + verb[0].length;
  if (verb[1].toUpperCase() === "CONSTRUCT") {
    const template = /^\s*\{/.exec(text.slice(from));
    if (!template) return -1;
    from = closingBrace(text, from + template[0].length - 1);
  }
  return groupStart(text, from);
}

/** The offset just after the first `{` from `from` that is not inside parentheses, or -1. */
function groupStart(text: string, from: number): number {
  // An expression in the SELECT clause can hold an EXISTS { … } group.
  let depth = 0;
  for (let i = from; i < text.length; i += 1) {
    if (text[i] === "(") depth += 1;
    else if (text[i] === ")") depth -= 1;
    else if (text[i] === "{" && depth === 0) return i + 1;
  }
  return -1;
}

function mentions(text: string, variable: string): boolean {
  return new RegExp(`[?$]${variable}(?![\\w\\u00B7-\\uFFFF])`).test(text);
}

/** Whether a SELECT clause returns `variable`: by name, as `… AS ?variable`, or with `*`. */
function selects(clause: string, variable: string): boolean {
  let outside = "";
  let depth = 0;
  for (let i = 0; i < clause.length; i += 1) {
    if (clause[i] === "(") depth += 1;
    else if (clause[i] === ")") depth -= 1;
    else if (depth === 0) outside += clause[i];
  }
  return (
    /^\s*((DISTINCT|REDUCED)\s*)?\*/i.test(outside) ||
    mentions(outside, variable) ||
    new RegExp(`\\b[Aa][Ss]\\s*[?$]${variable}\\s*\\)`).test(clause)
  );
}

/** Whether a subquery uses `variable` and does not return it, so that nothing can set it. */
function hidesVariable(text: string, variable: string): boolean {
  for (const { index, 0: opening } of text.matchAll(/\{\s*SELECT\b(?![:.-])/gi)) {
    const clause = index + opening.length;
    const group = groupStart(text, clause);
    if (group < 0) continue;
    if (selects(text.slice(clause, group - 1), variable)) continue;
    if (mentions(text.slice(clause, closingBrace(text, index)), variable)) return true;
  }
  return false;
}

/** What is wrong with one query of a lens, or null. Syntax errors are for the engine to find. */
export function lensQueryProblem(slot: LensSlot, query: string): string | null {
  const info = LENS_SLOTS.find((s) => s.slot === slot);
  if (!info) return "Unknown query.";
  const text = blankLiteralsCommentsAndIris(query);
  if (text.trim() === "") return info.required ? "This query is required." : null;
  if (query.length > MAX_LENS_QUERY_CHARS) {
    return `This query is longer than ${MAX_LENS_QUERY_CHARS.toLocaleString("en")} characters.`;
  }
  const form = classifyQuery(query);
  if (form === "update") return "A lens can only read data, and this is an update.";
  if (slot === "start") {
    return GRAPH_FORMS.includes(form) ? null : "Use a CONSTRUCT or DESCRIBE query.";
  }
  if (slot === "expand") {
    if (form !== "construct") return "Use a CONSTRUCT query.";
  } else if (form !== "select") return "Use a SELECT query.";

  const variable = info.binds as string;
  const start = whereGroupStart(text);
  if (start < 0) {
    return form === "construct"
      ? "Write the query as CONSTRUCT { … } WHERE { … }, so that ?node can be set."
      : "The query needs a WHERE { … } group.";
  }
  if (!mentions(text.slice(start, closingBrace(text, start - 1)), variable)) {
    return `Use ?${variable} in the WHERE group: it is the ${variable === "node" ? "node" : "property"} the query is about.`;
  }
  if (slot === "nodes" || slot === "edges") {
    const clause = text.slice(prologueEnd(text) + "SELECT".length, start - 1);
    if (!selects(clause, variable)) {
      return `Add ?${variable} to the SELECT clause: results are matched by it.`;
    }
  }
  if (hidesVariable(text.slice(start - 1), variable)) {
    return `A subquery uses ?${variable} without returning it, so it would answer for everything and not only for the ${variable === "node" ? "selected node" : "property"}. Add ?${variable} to its SELECT clause, or use another variable name in it.`;
  }
  return null;
}

/** The problems of a lens by query. Empty when it can be used. */
export function lensProblems(queries: LensQueries): Partial<Record<LensSlot, string>> {
  const problems: Partial<Record<LensSlot, string>> = {};
  for (const { slot } of LENS_SLOTS) {
    const problem = lensQueryProblem(slot, queries[slot]);
    if (problem) problems[slot] = problem;
  }
  return problems;
}

export function lensUsesService(queries: LensQueries): boolean {
  return LENS_SLOTS.some(({ slot }) => queryUsesService(queries[slot]));
}

// ---------------------------------------------------------------------------
// Terms in queries.
// ---------------------------------------------------------------------------

function toSparqlTerm(t: RdfTerm): SparqlTerm {
  switch (t.kind) {
    case "iri":
      return { type: "uri", value: unescapeNT(t.value) };
    case "bnode":
      return { type: "bnode", value: t.label };
    case "literal": {
      const term: SparqlAtomicTerm = { type: "literal", value: unescapeNT(t.value) };
      if (t.datatype !== undefined) term.datatype = unescapeNT(t.datatype);
      if (t.lang !== undefined) {
        const [lang, dir] = t.lang.split("--");
        term["xml:lang"] = lang;
        if (dir !== undefined) term["its:dir"] = dir as "ltr" | "rtl";
      }
      return term;
    }
    case "triple":
      return {
        type: "triple",
        value: {
          subject: toSparqlTerm(t.s),
          predicate: toSparqlTerm(t.p),
          object: toSparqlTerm(t.o),
        },
      };
  }
}

function hasBlankNode(t: RdfTerm): boolean {
  return t.kind === "triple" ? [t.s, t.p, t.o].some(hasBlankNode) : t.kind === "bnode";
}

/** Why no query can be asked about a term, or null when one can. */
export function termRefusal(t: RdfTerm): string | null {
  if (hasBlankNode(t)) {
    return "This is a blank node. It has no name a query could use, so it cannot be opened.";
  }
  try {
    termToNTriples(toSparqlTerm(t));
    return null;
  } catch {
    return "This term cannot be written in a query, so it cannot be opened.";
  }
}

/**
 * `query` with `?variable` set to `terms`: a `VALUES` block at the start of its WHERE group.
 * There (and not after the query) the parts of that group itself can use it: an OPTIONAL, and a
 * FILTER or BIND. A group nested in it, such as a UNION part or a subquery, is worked out without
 * it and then matched, so it must bind the variable in a pattern of its own. A subquery that is
 * the whole group gets braces of its own, because nothing can stand beside it.
 * Throws when a term cannot be written or the query has no such group.
 */
export function bindTerms(
  query: string,
  variable: "node" | "edge",
  terms: readonly RdfTerm[],
): string {
  const text = blankLiteralsCommentsAndIris(query);
  const at = whereGroupStart(text);
  if (at < 0) throw new Error(`The query has no WHERE group for ?${variable}.`);
  const values = terms.map((t) => {
    if (hasBlankNode(t)) throw new Error("A blank node cannot be used in a query.");
    return termToNTriples(toSparqlTerm(t));
  });
  const block = ` VALUES ?${variable} { ${values.join(" ")} } `;
  if (!/^\s*SELECT\b(?![:.-])/i.test(text.slice(at))) return query.slice(0, at) + block + query.slice(at);
  const end = closingBrace(text, at - 1);
  return `${query.slice(0, at)}${block}{${query.slice(at, end)}}${query.slice(end)}`;
}

/**
 * The exact text to run for one query of a lens. Throws when it is not allowed to run, whatever
 * route the lens took to get here.
 */
export function lensQueryText(
  lens: LensQueries,
  slot: LensSlot,
  terms: readonly RdfTerm[] = [],
): string {
  const info = LENS_SLOTS.find((s) => s.slot === slot);
  const problem = lensQueryProblem(slot, lens[slot]);
  if (problem) throw new Error(problem);
  const text = info?.binds ? bindTerms(lens[slot], info.binds, terms) : lens[slot];
  if (classifyQuery(text) !== classifyQuery(lens[slot])) {
    throw new Error("The query could not be prepared safely.");
  }
  return text;
}

/** A node to check a query with, before there is a real one. */
export const SAMPLE_TERM: RdfTerm = {
  kind: "iri",
  value: "http://example.org/",
  nt: "<http://example.org/>",
};

// ---------------------------------------------------------------------------
// Names, storage, import and export.
// ---------------------------------------------------------------------------

/** One line of plain text: no control or text-direction characters, and not too long. */
export function cleanLensName(name: string): string {
  const cleaned = name
    .replace(/[\u0000-\u001F\u007F-\u009F\u061C\u200E\u200F\u2028-\u202E\u2066-\u2069]+/g, " ")
    .trim();
  return Array.from(cleaned).slice(0, MAX_LENS_NAME_CHARS).join("") || "Untitled lens";
}

/** `name`, or `name (2)`, `name (3)`… when it is taken. */
export function uniqueLensName(name: string, taken: readonly string[]): string {
  const base = cleanLensName(name);
  if (!taken.includes(base)) return base;
  const chars = Array.from(base);
  for (let i = 2; ; i += 1) {
    const suffix = ` (${i})`;
    const candidate = chars.slice(0, MAX_LENS_NAME_CHARS - suffix.length).join("").trimEnd() + suffix;
    if (!taken.includes(candidate)) return candidate;
  }
}

/** An id no stored record uses, readable or not. */
export function newLensId(stored: readonly unknown[] | undefined): string {
  const taken = new Set((stored ?? []).map((raw) => (raw as { id?: unknown } | null)?.id));
  for (let i = 1; ; i += 1) if (!taken.has(`lens-${i}`)) return `lens-${i}`;
}

type Parsed = { ok: true; name: string; queries: LensQueries } | { ok: false; problem: string };

/** Read the name and queries out of unknown JSON, and check them. */
function parseLensBody(value: unknown): Parsed {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    return { ok: false, problem: "It is not a graph lens." };
  }
  const record = value as Record<string, unknown>;
  if (typeof record.name !== "string") return { ok: false, problem: "It has no name." };
  const queries = {} as LensQueries;
  for (const { slot, title } of LENS_SLOTS) {
    const query = record[slot] ?? "";
    if (typeof query !== "string") {
      return { ok: false, problem: `"${title}" is not text.` };
    }
    queries[slot] = query;
  }
  const problems = lensProblems(queries);
  const first = LENS_SLOTS.find(({ slot }) => problems[slot]);
  if (first) return { ok: false, problem: `"${first.title}": ${problems[first.slot]}` };
  return { ok: true, name: cleanLensName(record.name), queries };
}

export interface StoredLenses {
  lenses: GraphLens[];
  /** Records this version cannot use, kept as they are so that saving does not destroy them. */
  unreadable: { raw: unknown; problem: string }[];
}

/** Read the lens list of a workspace record. Absent in records from before lenses existed. */
export function parseStoredLenses(value: readonly unknown[] | undefined): StoredLenses {
  const result: StoredLenses = { lenses: [], unreadable: [] };
  const ids = new Set([DEFAULT_LENS.id]);
  for (const raw of value ?? []) {
    const parsed = parseLensBody(raw);
    const id = (raw as { id?: unknown } | null)?.id;
    if (!parsed.ok) result.unreadable.push({ raw, problem: parsed.problem });
    else if (typeof id !== "string" || id === "" || ids.has(id)) {
      result.unreadable.push({ raw, problem: "It has no id of its own." });
    } else {
      ids.add(id);
      result.lenses.push({ id, name: parsed.name, ...parsed.queries });
    }
  }
  return result;
}

const LENS_FORMAT = "sparq-graph-lens";
const LENS_FORMAT_VERSION = 1;

export function exportLens(lens: GraphLens): string {
  const queries = Object.fromEntries(LENS_SLOTS.map(({ slot }) => [slot, lens[slot]]));
  return `${JSON.stringify(
    { format: LENS_FORMAT, version: LENS_FORMAT_VERSION, name: lens.name, ...queries },
    null,
    2,
  )}\n`;
}

/** Read an exported lens. The result still needs an id and a free name. */
export function importLens(text: string): Parsed {
  if (text.length > MAX_LENS_FILE_CHARS) return { ok: false, problem: "The file is too large." };
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return { ok: false, problem: "The file is not JSON." };
  }
  const { format, version } = (value ?? {}) as { format?: unknown; version?: unknown };
  if (format !== LENS_FORMAT) return { ok: false, problem: "The file is not a graph lens." };
  if (version !== LENS_FORMAT_VERSION) {
    return { ok: false, problem: "The lens was made by a version of sparq this one cannot read." };
  }
  return parseLensBody(value);
}

/** A file name for an exported lens. */
export function lensFileName(name: string): string {
  const stem = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return `${stem || "graph"}.lens.json`;
}
