/** Triple and Quad Pattern Fragments: servers that answer one pattern at a time, in pages. */
import type * as RDF from '@rdfjs/types';
import type { TermFactory } from '../terms.js';
import { expandTemplate, formValue, type Hypermedia, type SearchForm } from './hypermedia.js';
import { matches, type Position, type QuadPattern, type Source } from './source.js';

/** How many pages are asked for at the same time. */
const PARALLEL_LOOKUPS = 10;
const KEPT_PAGES = 500;

export interface Page extends Hypermedia {
  quads: RDF.Quad[];
}

/** Keeps the pages of a server that were asked for last. */
export class PageCache {
  readonly #pages = new Map<string, Promise<Page>>();

  /** Adds a page that was read already. */
  add(url: string, page: Page): void {
    this.#pages.set(url, Promise.resolve(page));
  }

  get(url: string, fetchPage: () => Promise<Page>): Promise<Page> {
    let page = this.#pages.get(url);
    if (!page) {
      if (this.#pages.size >= KEPT_PAGES) this.#pages.delete(this.#pages.keys().next().value!);
      page = fetchPage();
      this.#pages.set(url, page);
      page.catch(() => this.#pages.delete(url));
    }
    return page;
  }
}

export class FragmentsSource implements Source {
  readonly lookupCost: number;

  constructor(
    readonly id: string,
    private readonly form: SearchForm,
    /** The graph that the server uses for its default graph. */
    private readonly defaultGraph: string | undefined,
    pageSize: number | undefined,
    private readonly factory: TermFactory,
    private readonly getPage: (url: string) => Promise<Page>,
  ) {
    // One request gives a page of a scan, or the result of a lookup.
    this.lookupCost = pageSize || 100;
  }

  /** The address of the first page for a pattern. Nothing if the server can't hold such quads. */
  #url({ subject, predicate, object, graph }: QuadPattern): string | undefined {
    const values: Record<string, string> = {};
    if (subject) values[this.form.subject] = formValue(subject);
    if (predicate) values[this.form.predicate] = formValue(predicate);
    if (object) values[this.form.object] = formValue(object);
    if (graph?.termType === 'DefaultGraph') {
      // A server that has graphs, and doesn't say which is the default one, has none.
      if (this.form.graph && this.defaultGraph === undefined) return undefined;
      if (this.form.graph) values[this.form.graph] = this.defaultGraph!;
    } else if (graph) {
      if (!this.form.graph) return undefined;
      values[this.form.graph] = formValue(graph);
    }
    return expandTemplate(this.form.template, values);
  }

  async* match(pattern: QuadPattern): AsyncIterable<RDF.Quad[]> {
    const seen = new Set<string>();
    for (let url = this.#url(pattern); url !== undefined && !seen.has(url);) {
      seen.add(url);
      const page = await this.getPage(url);
      yield page.quads.map((quad) => this.#normal(quad)).filter((quad) => matches(pattern, quad));
      url = page.next;
    }
  }

  async count(pattern: QuadPattern): Promise<number | undefined> {
    const url = this.#url(pattern);
    if (url === undefined) return 0;
    const page = await this.getPage(url);
    return page.count ?? (page.next === undefined ? page.quads.length : undefined);
  }

  async* matchMany(pattern: QuadPattern, position: Position, values: readonly RDF.Term[]): AsyncIterable<RDF.Quad[]> {
    for (let start = 0; start < values.length; start += PARALLEL_LOOKUPS) {
      yield* await Promise.all(values.slice(start, start + PARALLEL_LOOKUPS).map(async (term) => {
        const quads: RDF.Quad[] = [];
        for await (const batch of this.match({ ...pattern, [position]: term })) quads.push(...batch);
        return quads;
      }));
    }
  }

  #normal(quad: RDF.Quad): RDF.Quad {
    if (quad.graph.value !== this.defaultGraph || quad.graph.termType !== 'NamedNode') return quad;
    return this.factory.quad(quad.subject, quad.predicate, quad.object, this.factory.defaultGraph());
  }
}
