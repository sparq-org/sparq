import { termToNTriples, type ProvModule } from "@sparq/client";
import { isQueryIri } from "./query-iri.js";

export const LINEAGE_QUERY = `CONSTRUCT { ?s ?p ?o }
WHERE {
  { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } }
}`;

export interface Derivation {
  triples: [string, string, string][];
  activity: string;
  entity: string;
  turtle: string;
  nquads: string;
}

export function namedInputs(graphs: { graph: string | null }[]) {
  return graphs.flatMap(({ graph }) => graph === null ? [] : [graph]).join("\n");
}

export function lineageOptions(text: string, party: string) {
  const inputs: string[] = [];
  for (const [index, line] of text.split("\n").entries()) {
    const iri = line.trim();
    if (!iri) continue;
    if (!isQueryIri(iri)) throw new Error(`Enter a full input IRI on line ${index + 1}.`);
    inputs.push(iri);
  }
  const agent = party.trim() || null;
  if (agent && !isQueryIri(agent)) throw new Error("Enter a full agent IRI or leave it blank.");
  return { inputs, agent };
}

export function deriveGraph(
  module: ProvModule, data: string, query: string, options: ReturnType<typeof lineageOptions>,
): Derivation {
  return JSON.parse(module.derive(data, "nquads", query, JSON.stringify(options)));
}

/** One dataset import keeps the record and its named result graph together. */
export function lineageDataset(result: Derivation): string {
  const graph = termToNTriples({ type: "uri", value: result.entity });
  const facts = result.triples.map(([s, p, o]) => `${s} ${p} ${o} ${graph} .`);
  return [result.nquads, ...facts].join("\n");
}
