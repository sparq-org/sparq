/** Where updates write: RDF/JS stores, stores of the engine, SPARQL endpoints and web resources. */
import type * as RDF from '@rdfjs/types';
import type { SparqStore } from '@sparq-org/sparq';
import { ArrayIterator } from 'asynciterator';
import type { HttpClient } from './http.js';
import { readStream, storeBehind } from './sources/memory.js';
import { termKey, type TermFactory } from './terms.js';
import type { QueryContext } from './types.js';

export type GraphChoice = 'ALL' | 'NAMED' | readonly (RDF.NamedNode | RDF.DefaultGraph)[];

export interface Destination {
  /** Deletes first, then inserts. */
  apply(deletes: RDF.Quad[] | undefined, inserts: RDF.Quad[] | undefined): Promise<void>;
  clear(graphs: GraphChoice): Promise<void>;
  has(graph: RDF.NamedNode): Promise<boolean>;
}

/** An RDF/JS store, or a dataset with only `add` and `delete`. */
export class RdfJsDestination implements Destination {
  constructor(private readonly store: RDF.Store | RDF.DatasetCore, private readonly factory: TermFactory) {}

  async apply(deletes: RDF.Quad[] | undefined, inserts: RDF.Quad[] | undefined): Promise<void> {
    if ('import' in this.store) {
      if (deletes) await finished(this.store.remove(streamOf(deletes)));
      if (inserts) await finished(this.store.import(streamOf(inserts)));
      return;
    }
    for (const quad of deletes ?? []) this.store.delete(quad);
    for (const quad of inserts ?? []) this.store.add(quad);
  }

  async clear(graphs: GraphChoice): Promise<void> {
    if (typeof graphs !== 'string') {
      for (const graph of graphs) await this.#clearGraph(graph);
      return;
    }
    const found = new Map<string, RDF.Quad_Graph>();
    for (const { graph } of await this.#match()) if (graph.termType !== 'DefaultGraph') found.set(termKey(graph), graph);
    if (graphs === 'ALL') await this.#clearGraph(this.factory.defaultGraph());
    for (const graph of found.values()) await this.#clearGraph(graph);
  }

  async #clearGraph(graph: RDF.Quad_Graph): Promise<void> {
    if ('deleteGraph' in this.store) await finished(this.store.deleteGraph(graph));
    else await this.apply(await this.#match(graph), undefined);
  }

  async has(graph: RDF.NamedNode): Promise<boolean> {
    return (await this.#match(graph)).length > 0;
  }

  async #match(graph?: RDF.Quad_Graph): Promise<RDF.Quad[]> {
    const result = this.store.match(undefined, undefined, undefined, graph);
    if (Symbol.iterator in result) return [...result];
    const quads: RDF.Quad[] = [];
    for await (const batch of readStream(result)) quads.push(...batch);
    return quads;
  }
}

function streamOf(quads: RDF.Quad[]): RDF.Stream {
  return new ArrayIterator(quads, { autoStart: false }) as unknown as RDF.Stream;
}

function finished(events: { on(event: string, listener: (error: Error) => void): unknown }): Promise<void> {
  return new Promise((resolve, reject) => {
    events.on('end', () => resolve());
    events.on('error', reject);
  });
}

/** A store of the engine. */
export class StoreDestination implements Destination {
  constructor(readonly store: SparqStore) {}

  async apply(deletes: RDF.Quad[] = [], inserts: RDF.Quad[] = []): Promise<void> {
    this.store.applyDelta(inserts, deletes);
  }

  async clear(graphs: GraphChoice): Promise<void> {
    if (typeof graphs === 'string') this.store.update(`CLEAR ${graphs}`);
    else for (const graph of graphs) this.store.update(graph.termType === 'DefaultGraph' ? 'CLEAR DEFAULT' : `CLEAR SILENT GRAPH ${termKey(graph)}`);
  }

  async has(graph: RDF.NamedNode): Promise<boolean> {
    return this.store.queryBoolean(`ASK { GRAPH ${termKey(graph)} { ?s ?p ?o } }`);
  }

  static behind(value: unknown): StoreDestination | undefined {
    const store = storeBehind(value);
    return store && new StoreDestination(store);
  }
}

/** The text of `DELETE DATA` and `INSERT DATA` for quads. */
function writeChanges(deletes: RDF.Quad[] | undefined, inserts: RDF.Quad[] | undefined): string {
  const block = (keyword: string, quads: RDF.Quad[]): string => `${keyword} DATA {\n${quads.map((quad) => {
    const triple = `${termKey(quad.subject)} ${termKey(quad.predicate)} ${termKey(quad.object)} .`;
    return quad.graph.termType === 'DefaultGraph' ? `  ${triple}\n` : `  GRAPH ${termKey(quad.graph)} { ${triple} }\n`;
  }).join('')}}`;
  for (const quad of deletes ?? []) {
    if ([quad.subject, quad.object].some(hasBlankNode)) {
      throw new Error(`Unable to delete '${termKey(quad.subject)} ${termKey(quad.predicate)} ${termKey(quad.object)} .' via a SPARQL Update, as blank nodes can not be referred to by label. Consider replacing the contents of the destination instead.`);
    }
  }
  return [deletes && block('DELETE', deletes), inserts && block('INSERT', inserts)].filter(Boolean).join(' ;\n');
}

function hasBlankNode(term: RDF.Term): boolean {
  return term.termType === 'BlankNode' || (term.termType === 'Quad' && [term.subject, term.object].some(hasBlankNode));
}

async function send(http: HttpClient, url: string, init: RequestInit, context: QueryContext): Promise<void> {
  const response = await http.fetch(url, init, context);
  if (response.status >= 400) {
    const body = response.body ? await response.text() : 'empty response';
    throw new Error(`Could not update ${url} (HTTP status ${response.status}):\n${body}`);
  }
  await response.body?.cancel();
}

/** A SPARQL endpoint for updates. */
export class EndpointDestination implements Destination {
  constructor(readonly url: string, private readonly http: HttpClient, private readonly context: QueryContext) {}

  update(text: string): Promise<void> {
    return send(this.http, this.url, { method: 'POST', headers: { 'content-type': 'application/sparql-update' }, body: text }, this.context);
  }

  async apply(deletes: RDF.Quad[] | undefined, inserts: RDF.Quad[] | undefined): Promise<void> {
    if (deletes?.length || inserts?.length) await this.update(writeChanges(deletes, inserts));
  }

  clear(graphs: GraphChoice): Promise<void> {
    const text = typeof graphs === 'string'
      ? `CLEAR ${graphs}`
      : graphs.map((graph) => (graph.termType === 'DefaultGraph' ? 'CLEAR DEFAULT' : `CLEAR GRAPH ${termKey(graph)}`)).join(' ;\n');
    return this.update(text);
  }

  async has(): Promise<boolean> {
    // The endpoint checks this itself when it creates a graph.
    return false;
  }
}

/** A document on the web that takes changes as SPARQL Update, or as a whole when it is new. */
export class ResourceDestination implements Destination {
  constructor(
    private readonly url: string,
    /** Whether to send changes with PATCH. Otherwise the new content is sent with PUT. */
    private readonly patch: boolean,
    private readonly http: HttpClient,
    private readonly context: QueryContext,
  ) {}

  async apply(deletes: RDF.Quad[] | undefined, inserts: RDF.Quad[] | undefined): Promise<void> {
    if (this.patch) {
      const body = writeChanges(deletes, inserts);
      return send(this.http, this.url, { method: 'PATCH', headers: { 'content-type': 'application/sparql-update' }, body }, this.context);
    }
    if (deletes) throw new Error('Put-based LDP destinations don\'t support deletions');
    // N-Triples is also valid Turtle, the one format that every Solid and LDP server takes.
    const body = (inserts ?? []).map((quad) => {
      if (quad.graph.termType !== 'DefaultGraph') throw new Error('Put-based LDP destinations don\'t support named graphs');
      return `${termKey(quad.subject)} ${termKey(quad.predicate)} ${termKey(quad.object)} .\n`;
    }).join('');
    return send(this.http, this.url, { method: 'PUT', headers: { 'content-type': 'text/turtle' }, body }, this.context);
  }

  async clear(): Promise<void> {
    throw new Error(`${this.patch ? 'Patch-based SPARQL Update' : 'Put-based LDP'} destinations don't support named graphs`);
  }

  async has(): Promise<boolean> {
    return this.clear().then(() => false);
  }
}
