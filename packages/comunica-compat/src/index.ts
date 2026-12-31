/**
 * The `QueryEngine` API of Comunica over the sparq engine.
 *
 * ```ts
 * import { QueryEngine } from '@sparq-org/comunica-compat';
 *
 * const engine = new QueryEngine();
 * const bindings = await engine.queryBindings('SELECT * WHERE { ?s ?p ?o } LIMIT 10', { sources: [store] });
 * bindings.on('data', (binding) => console.log(binding.get('s')?.value));
 * ```
 */
export { QueryEngine } from './engine.js';
export { QueryEngineFactory } from './factory.js';
export { Bindings, BindingsFactory } from './bindings.js';
export { BlankNodeScoped } from './terms.js';
export type { Algebra, Operation } from './algebra.js';
export type { Plan } from './explain.js';
export type * from './types.js';
