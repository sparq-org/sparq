/** Reading the solutions of the engine in batches. */
import { SparqlJsonRowsParser, type SparqStore, type SparqlJsonTerm } from '@sparq-org/sparq';

export type JsonRow = Record<string, SparqlJsonTerm>;

export function* selectRows(store: SparqStore, query: string): Generator<JsonRow[], void, undefined> {
  const parser = new SparqlJsonRowsParser();
  for (const chunk of store.queryJsonChunks(query)) {
    const rows = parser.push(chunk);
    if (rows.length > 0) yield rows;
  }
}
