/**
 * Code written with the types of Comunica has to compile with the engine of this package. This is
 * only checked by the compiler, with `npm run test:types`.
 */
import type { BindingsStream, IQueryEngine, QueryStringContext } from '@comunica/types';
import type * as RDF from '@rdfjs/types';
import { Store } from 'n3';
import { QueryEngine, QueryEngineFactory } from '@sparq-org/comunica-compat';
import { QueryEngine as FileQueryEngine } from '@sparq-org/comunica-compat/file';

/** Any engine of Comunica fits here. */
async function names(engine: IQueryEngine, context: QueryStringContext): Promise<string[]> {
  const bindings: BindingsStream = await engine.queryBindings('SELECT ?name WHERE { ?s ?p ?name }', context);
  return bindings.map((binding) => binding.get('name')!.value).toArray();
}

export async function dropIn(quads: RDF.Quad[]) {
  const store = new Store(quads);
  const engine: IQueryEngine = new QueryEngine();
  await names(engine, { sources: [store] });
  await names(new FileQueryEngine(), { sources: ['data.ttl'] });
  await names(await new QueryEngineFactory().create(), { sources: [store, { type: 'sparql', value: 'https://example.org/sparql' }] });

  const query: string = 'CONSTRUCT WHERE { ?s ?p ?o }';
  const result = await new QueryEngine().query(query, { sources: [store], destination: store, lenient: true });
  if (result.resultType === 'quads') {
    const stream: RDF.ResultStream<RDF.Quad> = await result.execute();
    stream.on('data', (quad) => quad.subject.value);
  } else if (result.resultType === 'boolean') {
    const answer: boolean = await result.execute();
    return answer;
  }
  const { data } = await new QueryEngine().resultToString(result, 'text/turtle');
  data.on('data', (chunk) => String(chunk));
  return undefined;
}
