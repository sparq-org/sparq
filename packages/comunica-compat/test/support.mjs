/** Data, a web that only exists in memory, and results in a form that is easy to compare. */
import { SparqStore } from '@sparq-org/sparq';
import { Parser, Store } from 'n3';

export const EX = 'http://example.org/';
const PREFIXES = `@prefix : <${EX}> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> . `;
export const PROLOGUE = `PREFIX : <${EX}> `;

/** A store of another RDF/JS library, from TriG that can use the prefix `:`. */
export function n3Store(trig = '') {
  return new Store(new Parser({ format: 'TriG', blankNodePrefix: '' }).parse(PREFIXES + trig));
}

export function sparqStore(trig = '') {
  return SparqStore.fromString(PREFIXES + trig, 'trig', { dataset: true });
}

/** A term as short text: `:a` for an IRI in the namespace of the tests. */
export function show(term) {
  switch (term?.termType) {
    case undefined: return '-';
    case 'NamedNode': return term.value.startsWith(EX) ? `:${term.value.slice(EX.length)}` : `<${term.value}>`;
    case 'BlankNode': return `_:${term.value}`;
    case 'DefaultGraph': return '';
    case 'Quad': return `<<${[term.subject, term.predicate, term.object].map(show).join(' ')}>>`;
    default: return JSON.stringify(term.value) + (term.language ? `@${term.language}` : '');
  }
}

/** The solutions of a SELECT query as sorted lines, such as `s=:a o="1"`. */
export async function select(engine, query, context) {
  const stream = await engine.queryBindings(PROLOGUE + query, context);
  return (await stream.toArray()).map((row) => [...row].map(([{ value }, term]) => `${value}=${show(term)}`).join(' ')).sort();
}

export function showQuads(quads) {
  return [...quads].map((quad) => [quad.subject, quad.predicate, quad.object, quad.graph].map(show).join(' ').trim()).sort();
}

export async function text(stream) {
  let result = '';
  for await (const chunk of stream) result += chunk;
  return result;
}

/**
 * A `fetch` that answers from a table of URLs. A page is its text, or an object with `body`,
 * `type`, `status` and `headers`, or a function that gets the request and gives one of these.
 */
export function web(pages) {
  const requests = [];
  async function fetch(input, init = {}) {
    const url = new URL(input);
    const request = { url: url.href, method: init.method ?? 'GET', headers: new Headers(init.headers), body: init.body === undefined ? undefined : String(init.body) };
    requests.push(request);
    const page = pages[url.href] ?? pages[`${url.origin}${url.pathname}`];
    const answer = typeof page === 'function' ? await page(request) : page;
    if (answer === undefined) return new Response('There is no such page', { status: 404 });
    if (answer instanceof Response) return answer;
    const { body, type = 'text/turtle', status = 200, headers = {} } = typeof answer === 'string' ? { body: PREFIXES + answer } : answer;
    return Object.defineProperty(new Response(body, { status, headers: { 'content-type': type, ...headers } }), 'url', { value: url.href });
  }
  return { fetch, requests };
}

/** The query that a request to an endpoint asks, in any of the ways to send it. */
export function queryOf({ url, headers, body }) {
  return new URL(url).searchParams.get('query')
    ?? (headers.get('content-type') === 'application/x-www-form-urlencoded' ? new URLSearchParams(body).get('query') : body);
}

/** A page for {@link web} that answers queries over a store of the engine. */
export function endpoint(store, { refuse } = {}) {
  return (request) => {
    const query = queryOf(request);
    if (refuse?.test(query)) return { status: 500, body: 'refused' };
    if (/^\s*(?:PREFIX [^>]*>\s*)*(?:CONSTRUCT|DESCRIBE)/.test(query)) return { type: 'application/n-triples', body: store.queryQuadsString(query) };
    return { type: 'application/sparql-results+json', body: store.queryJson(query) };
  };
}

/** The least that an RDF/JS stream is: an emitter of `data` and `end`. */
export function streamOf(quads) {
  const listeners = {};
  const stream = {
    on(event, listener) {
      listeners[event] = listener;
      if (event === 'data') {
        queueMicrotask(() => {
          for (const item of quads) listener(item);
          listeners.end?.();
        });
      }
      return stream;
    },
  };
  return stream;
}
