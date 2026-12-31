/** An engine that can also read local files, like `@comunica/query-sparql-file`. Only for Node.js. */
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { QueryEngine as WebQueryEngine } from './engine.js';

export class QueryEngine extends WebQueryEngine {
  constructor() {
    super(async (address) => {
      const file = address.startsWith('file:') ? fileURLToPath(address) : path.resolve(address);
      return { body: await readFile(file), url: pathToFileURL(file).href };
    });
  }
}

export class QueryEngineFactory {
  async create(): Promise<QueryEngine> {
    return new QueryEngine();
  }
}

export { Bindings, BindingsFactory } from './bindings.js';
export { BlankNodeScoped } from './terms.js';
export type { Algebra, Operation } from './algebra.js';
export type * from './types.js';
