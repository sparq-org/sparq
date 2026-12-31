import { resultRows, type SparqlBinding, type VectorDataset, type VectorStats } from "@sparq/client";
import { bounded, chooseLabels, iriOf, iriToken, valuesClause } from "./explore-query.js";

export const VECTOR_SAMPLE = `@prefix ex: <https://example.org/parks/> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
ex:oak rdfs:label "Oak Park" ; ex:vector "1, 0" .
ex:oaks rdfs:label "Oak Parks" ; ex:vector "[0.95, 0.05]" .
ex:lake rdfs:label "Lake View" ; ex:vector "0, 1" .
ex:hill rdfs:label "Hill View" ; ex:vector "[-1, 0]" .`;

export const LABEL_DIMENSION = 64;
export const MAX_FILE_BYTES = 32 * 1024 * 1024;
export const MAX_K = 100;
const PREDICATE_LIMIT = 200;
const CHOICE_LIMIT = 5000;
const MATCH_LIMIT = 50;
const VECTOR_ROWS = 50_000;
// Check the same budget as VectorDataset before allocating arrays for the predicate.
const MAX_VECTOR_COMPONENTS = 4 * 1024 * 1024;
const numberToken = /^[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$/;

// Match sparq_vectors::label_predicates. Browse also recognises other name properties.
const LABELS = [
  "http://www.w3.org/2000/01/rdf-schema#label",
  "http://www.w3.org/2004/02/skos/core#prefLabel",
  "http://xmlns.com/foaf/0.1/name",
  "http://schema.org/name",
  "http://purl.org/dc/terms/title",
];

function read(dataset: VectorDataset, query: string) {
  return resultRows(JSON.parse(dataset.query(query)));
}

export function inspectVectors(dataset: VectorDataset) {
  const labels = bounded(read(dataset, `SELECT ?s ?lp ?l WHERE {
    ${valuesClause("lp", LABELS)}
    ?s ?lp ?l . FILTER(isIRI(?s) && isLiteral(?l))
  } ORDER BY ?s LIMIT ${CHOICE_LIMIT + 1}`), CHOICE_LIMIT);
  const names = chooseLabels(labels.rows, null, LABELS);
  const predicates = bounded(read(dataset, `SELECT DISTINCT ?p WHERE {
    ?s ?p ?v . FILTER(isIRI(?s) && isLiteral(?v))
  } ORDER BY ?p LIMIT ${PREDICATE_LIMIT + 1}`), PREDICATE_LIMIT);
  // Only offer the sample if we can rule out an existing source of vectors.
  const values = bounded(names.size ? [] : read(dataset, `SELECT ?v WHERE {
    ?s ?p ?v . FILTER(isIRI(?s) && isLiteral(?v))
  } LIMIT ${CHOICE_LIMIT + 1}`), CHOICE_LIMIT);
  const hasData = names.size > 0 || values.truncated || values.rows.some(({ v }) => {
    if (v?.type !== "literal") return false;
    try {
      return components(v.value, MAX_VECTOR_COMPONENTS).some((n) => n !== 0);
    } catch {
      return false;
    }
  });
  return {
    dataset, names, hasData, labelsTruncated: labels.truncated, valuesTruncated: values.truncated,
    predicates: predicates.rows.flatMap((row) => iriOf(row, "p") ?? []),
    predicatesTruncated: predicates.truncated,
  };
}

export function predicateQuery(iri: string) {
  return `SELECT ?s ?v WHERE {
    ?s ${iriToken(iri)} ?v . FILTER(isIRI(?s))
  } ORDER BY ?s LIMIT ${VECTOR_ROWS + 1}`;
}

function components(text: string, remaining: number): number[] {
  let count = 1;
  for (let i = 0; i < text.length && count <= remaining; i++) {
    if (text[i] === ",") count++;
  }
  if (count > remaining) throw new Error(`Maximum of ${MAX_VECTOR_COMPONENTS} vector components exceeded.`);
  let numbers: unknown;
  try {
    numbers = text.trimStart().startsWith("[") ? JSON.parse(text) : text.split(",").map((part) => {
      const token = part.trim();
      return token.length <= 128 && numberToken.test(token) ? Number(token) : NaN;
    });
  } catch {
    throw new Error("Expected comma-separated numbers or a JSON array.");
  }
  if (!Array.isArray(numbers) || !numbers.length || !numbers.every(Number.isFinite)) {
    throw new Error("Expected an array of finite numbers.");
  }
  return numbers;
}

export function predicateVectors(rows: SparqlBinding[]) {
  if (rows.length > VECTOR_ROWS) throw new Error(`More than ${VECTOR_ROWS} values. Choose a smaller predicate.`);
  if (!rows.length) throw new Error("No IRI subjects have this predicate.");
  const vectors = new Map<string, number[]>();
  let remaining = MAX_VECTOR_COMPONENTS;
  for (const row of rows) {
    const iri = iriOf(row, "s");
    if (!iri) throw new Error("Expected an IRI subject.");
    if (vectors.has(iri)) throw new Error(`${iri} has more than one vector.`);
    const v = row.v;
    if (v?.type !== "literal") throw new Error(`${iri} needs a literal vector.`);
    try {
      const numbers = components(v.value, remaining);
      remaining -= numbers.length;
      vectors.set(iri, numbers);
    } catch (e) {
      throw new Error(`${iri} — ${e instanceof Error ? e.message : e}`);
    }
  }
  return JSON.stringify(Object.fromEntries(vectors));
}

export interface Resource {
  iri: string;
  label?: string;
}

export type Input = { kind: "labels" } | { kind: "json"; text: string } | { kind: "predicate"; iri: string };

export function activateVectors(info: ReturnType<typeof inspectVectors>, source: Input) {
  const { dataset, names } = info;
  let stats: VectorStats;
  let choices: Resource[];
  if (source.kind === "labels") {
    const loaded = dataset.embedLabels(LABEL_DIMENSION);
    stats = { dimension: LABEL_DIMENSION, loaded, notInData: 0 };
    choices = Array.from(names, ([iri, label]) => ({ iri, label }));
  } else {
    const json = source.kind === "predicate"
      ? predicateVectors(read(dataset, predicateQuery(source.iri)))
      : source.text;
    // Validate the original text before JSON.parse can overwrite duplicate keys.
    stats = dataset.loadVectors(json);
    choices = [];
    let lookupError: unknown;
    for (const iri of Object.keys(JSON.parse(json))) {
      if (choices.length === CHOICE_LIMIT || choices.length === stats.loaded) break;
      if (stats.notInData) {
        try {
          dataset.nearest(iri, 0); // checks membership without running the scan
        } catch (error) {
          lookupError = error;
          continue;
        }
      }
      choices.push({ iri, label: names.get(iri) });
    }
    if (choices.length < Math.min(CHOICE_LIMIT, stats.loaded)) {
      throw lookupError ?? new Error("Some loaded vectors could not be found.");
    }
  }
  return { choices, stats, dataset };
}

export function matches(choices: Resource[], text: string) {
  const search = text.trim().toLowerCase();
  const results: Resource[] = [];
  for (const choice of choices) {
    if (!choice.iri.toLowerCase().includes(search) && !choice.label?.toLowerCase().includes(search)) continue;
    results.push(choice);
    if (results.length > MATCH_LIMIT) break;
  }
  return bounded(results, MATCH_LIMIT);
}

export function searchChoice(choices: Resource[], text: string, truncated: boolean) {
  const iri = text.trim();
  const exact = choices.find((item) => item.iri === iri);
  if (exact) return exact;
  if (truncated && iri.includes(":")) return { iri };
  return matches(choices, text).rows[0];
}

export function vectorSummary({ loaded, dimension, notInData }: VectorStats, labels: boolean) {
  const count = `${loaded} vector${loaded === 1 ? "" : "s"}`;
  const size = `${dimension} dimension${dimension === 1 ? "" : "s"}`;
  const absent = `${notInData} IRI${notInData === 1 ? "" : "s"} not in the data`;
  return labels ? `${count} · ${size}` : `${count} · ${size} · ${absent}`;
}

export function parseK(text: string) {
  // Only digits: `Number` rounds a fraction such as 1.00000000000000001 away.
  const value = /^[0-9]+$/.test(text.trim()) ? Number(text) : NaN;
  if (!(value >= 1 && value <= MAX_K)) {
    throw new Error(`Choose a whole number from 1 to ${MAX_K}.`);
  }
  return value;
}

export function vectorQuery(seed: string, k: number) {
  return `PREFIX vec: <http://sparq.dev/vec#>
SELECT ?resource ?score WHERE {
  (?resource ?score) vec:search (${iriToken(seed)} ${parseK(String(k))})
} ORDER BY DESC(?score) ?resource`;
}

/** The middle of a bar is zero, with negative scores to its left. */
export function scoreBar(score: number) {
  const delta = Math.max(-1, Math.min(score, 1)) * 50;
  return { left: `${50 + Math.min(0, delta)}%`, width: `${Math.abs(delta)}%` };
}
