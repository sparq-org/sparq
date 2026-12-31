/** The factory class that Comunica has beside its engine. */
import { QueryEngine } from './engine.js';

export class QueryEngineFactory {
  /** Makes a new engine. There are no config files here, because the engine has no parts to exchange. */
  async create(options: { configPath?: string } = {}): Promise<QueryEngine> {
    if (options.configPath !== undefined) {
      throw new Error('Config files of Comunica are not supported: this engine has no actors to configure');
    }
    return new QueryEngine();
  }
}
