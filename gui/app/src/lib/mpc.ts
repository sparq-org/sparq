// Joint answers over the graphs of several holders: what goes into `sparq-mpc-wasm` and what
// the panel shows of its result.

import { formatTerm, resultRows, resultVars, type SparqlResults } from "@sparq/client";

/** The part of `sparq-mpc-wasm` that this file uses. `skills/mpc/SKILL.md` describes the calls. */
export interface MpcModule {
  answerInTurns(request: string): string;
}

/** The most holders that a run can have. */
export const MAX_HOLDERS = 16;

/** Two employers know what people earn, and a housing office knows who lives where. */
export const MPC_SAMPLE = `@prefix ex: <http://example.org/> .
ex:bakery {
  ex:bakery ex:sector "Food" .
  ex:alice ex:salary 31000 .
  ex:bob ex:salary 27000 .
  ex:erin ex:salary 45000 .
}
ex:hospital {
  ex:hospital ex:sector "Health" .
  ex:alice ex:salary 12000 .
  ex:carol ex:salary 38000 .
  ex:dan ex:salary 52000 .
}
ex:housing {
  ex:alice ex:livesIn ex:flat7 .
  ex:bob ex:livesIn ex:flat7 .
  ex:carol ex:livesIn ex:flat7 .
  ex:dan ex:livesIn ex:flat9 .
}`;
export const SAMPLE_GRAPHS = ["bakery", "hospital", "housing"].map((name) => `http://example.org/${name}`);

const question = (select: string, pay = "?person ex:salary ?salary", end = "") => `PREFIX ex: <http://example.org/>
SELECT ${select}
WHERE {
  GRAPH ?employer { ${pay} }
  GRAPH ?office { ?person ex:livesIn ex:flat7 }
}${end}`;

/** Questions about the sample. */
export const MPC_QUESTIONS = [
  { label: "Does flat 7 earn over 100,000?", sparql: question("(SUM(?salary) > 100000 AS ?enough)") },
  { label: "What flat 7 earns", sparql: question("(SUM(?salary) AS ?total)") },
  { label: "Jobs in flat 7", sparql: question("(COUNT(*) AS ?jobs)") },
  {
    label: "Pay per sector",
    sparql: question("?sector (SUM(?salary) AS ?total)",
      "?person ex:salary ?salary . ?company ex:sector ?sector", "\nGROUP BY ?sector"),
  },
];

/** The query for everything in one graph. */
export const graphQuery = (graph: string) => `CONSTRUCT { ?s ?p ?o } WHERE { GRAPH <${graph}> { ?s ?p ?o } }`;

/** N-Triples as N-Quads of one graph. */
export const inGraph = (ntriples: string, graph: string) =>
  ntriples.split("\n").filter((line) => line.trim())
    .map((line) => line.replace(/\s*\.\s*$/, ` <${graph}> .\n`)).join("");

interface Response {
  answer: SparqlResults;
  sameAsPlain: boolean;
  limits: { factRows: number[]; registerRows: number[][]; maxValue: number | null; groups: string[] };
  holders: { factRows: number; registerRows: number[] }[];
  parties: {
    rounds: number; sentBytes: number; inputBytes: number; milliseconds: number; seen: string[][];
  }[];
}

export interface Holder {
  graph: string;
  /** Rows to add up or count, and rows to match. */
  rows: { facts: number; matches: number };
  /** The public limits on both. */
  limits: { facts: number; matches: number };
}

export interface JointResult {
  columns: string[];
  rows: string[][];
  sameAsPlain: boolean;
  holders: Holder[];
  /** The largest number that a holder may add. Null for a count. */
  maxValue: number | null;
  groups: string[];
  parties: Response["parties"];
}

const sum = (numbers: number[]) => numbers.reduce((a, b) => a + b, 0);

/** Answers `query`, with one holder for each entry of `graphs`: its name and its N-Quads. */
export function jointAnswer(api: MpcModule, query: string, graphs: [name: string, nquads: string][]): JointResult {
  const request = JSON.stringify({ query, holders: graphs.map(([, nquads]) => nquads) });
  const { answer, sameAsPlain, limits, holders, parties } = JSON.parse(api.answerInTurns(request)) as Response;
  const names = resultVars(answer);
  return {
    columns: names.map((name) => `?${name}`),
    rows: resultRows(answer).map((row) => names.map((name) => formatTerm(row[name]))),
    sameAsPlain,
    holders: graphs.map(([graph], h) => ({
      graph,
      rows: { facts: holders[h].factRows, matches: sum(holders[h].registerRows) },
      limits: { facts: limits.factRows[h], matches: sum(limits.registerRows.map((rows) => rows[h])) },
    })),
    maxValue: limits.maxValue,
    groups: limits.groups,
    parties,
  };
}
