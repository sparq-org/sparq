/** `explain`: what the engine did for a query. */
import type { Operation } from './algebra.js';
import type { Environment } from './evaluate.js';
import type { DatasetView } from './loader.js';
import { writeQuery } from './sparql.js';
import type { ExplainMode, QueryType } from './types.js';

export interface Plan {
  /** The query as it runs, after all rewriting. */
  query: string;
  /** Where the data came from, and how it was used. */
  sources: { id: string; use: 'endpoint' | 'direct' | 'loaded' }[];
  /** How many results the query has, for queries that give results. */
  results?: number;
  /** Milliseconds from the start until the last result. */
  time: number;
}

/**
 * Runs a query and reports on it. This is not a plan of Comunica: there is no tree of actors here,
 * because the engine evaluates the whole query at once.
 */
export async function explainPlan(
  mode: ExplainMode,
  { operation, environment, view }: { operation: Operation; environment: Environment; view: DatasetView },
  result: QueryType,
): Promise<Plan | string> {
  const start = performance.now();
  let results: number | undefined;
  if (result.resultType === 'bindings' || result.resultType === 'quads') {
    results = (await (await result.execute() as { toArray(): Promise<unknown[]> }).toArray()).length;
  } else await result.execute();
  const alone = environment.sources.length === 1 && Object.keys(view).length === 0 && !environment.functions.any;
  const plan: Plan = {
    query: writeQuery(operation),
    sources: environment.sources.map(({ id, endpoint, store }) => ({
      id,
      use: alone && endpoint ? 'endpoint' : alone && store ? 'direct' : 'loaded',
    })),
    ...(results === undefined ? {} : { results }),
    time: performance.now() - start,
  };
  if (mode === 'physical-json') return plan;
  return [
    plan.query,
    '',
    'sources:',
    ...plan.sources.map(({ id, use }) => `  ${id}: ${use}`),
    ...(mode === 'physical-stats' ? ['', `time: ${plan.time.toFixed(1)} ms`, ...(results === undefined ? [] : [`results: ${results}`])] : []),
  ].join('\n');
}
