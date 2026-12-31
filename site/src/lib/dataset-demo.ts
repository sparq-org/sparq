import {
  askValue, resultRows, resultVars, termToNTriples, type SparqlResults,
} from "@sparq/client";

export interface DemoQuery {
  id: string;
  caption: string;
  sparql: string;
  vars: string[];
  rows: string[][];
  rewrite?: boolean;
}

export interface DemoAnswer {
  vars: string[];
  rows: string[][];
  count: number;
  boolean: boolean | null;
}

export type RunQuery = (sparql: string, rewrite: boolean) => string;

const DISPLAY_ROWS = 100;

// Keep the captured terms and the live answers in the same N-Triples notation.
export function demoAnswer(example: DemoQuery, sparql: string, run?: RunQuery): DemoAnswer {
  if (!run) {
    if (example.sparql !== sparql) throw new Error("Only the original query has a captured answer.");
    return { vars: example.vars, rows: example.rows, count: example.rows.length, boolean: null };
  }
  const results: SparqlResults = JSON.parse(run(sparql, !!example.rewrite));
  if (typeof results?.boolean !== "boolean" &&
      (!Array.isArray(results?.head?.vars) || !Array.isArray(results.results?.bindings))) {
    throw new Error("Expected a SELECT or ASK result.");
  }
  const vars = resultVars(results);
  const bindings = resultRows(results);
  const rows = bindings.slice(0, DISPLAY_ROWS).map((row) =>
    vars.map((v) => Object.hasOwn(row, v) ? termToNTriples(row[v]) : ""),
  );
  return { vars, rows, count: bindings.length, boolean: askValue(results) };
}
