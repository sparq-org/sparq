/** Requests over HTTP, with the options that Comunica has for them. */
import type { QueryContext } from './types.js';

type Init = RequestInit & { duplex?: 'half' };

/** Longest `Accept` header. Browsers only allow a short one without asking the server first. */
const MAX_ACCEPT_LENGTH = 1024;
const MAX_ACCEPT_LENGTH_BROWSER = 128;
/** How often a request is repeated when the server says that it is overloaded, if nobody set a count. */
const OVERLOAD_RETRIES = 2;
const OVERLOAD_DELAY = 1000;
const CONNECTION_LOST = new Set(['ECONNRESET', 'EPIPE', 'UND_ERR_SOCKET', 'UND_ERR_CLOSED']);
const REPEATABLE_METHODS = new Set(['GET', 'HEAD', 'PUT', 'DELETE', 'OPTIONS', 'TRACE', 'QUERY']);

const inBrowser = (): boolean =>
  (typeof window === 'object' && typeof window.document === 'object')
  || typeof (globalThis as { importScripts?: unknown }).importScripts === 'function';

/** Writes the `Accept` header for media types with their priorities. */
export function acceptHeader(mediaTypes: Record<string, number>): string {
  const maxLength = inBrowser() ? MAX_ACCEPT_LENGTH_BROWSER : MAX_ACCEPT_LENGTH;
  const wildcard = '*/*;q=0.1';
  const parts: string[] = [];
  const sorted = Object.entries(mediaTypes).sort(([nameA, a], [nameB, b]) => b - a || nameA.localeCompare(nameB));
  let length = sorted.length - 1;
  for (const [mediaType, priority] of sorted) {
    const part = priority === 1 ? mediaType : `${mediaType};q=${priority.toFixed(3).replace(/0*$/, '')}`;
    if (length + part.length > maxLength) {
      while (parts.length > 0 && length + wildcard.length > maxLength) length -= parts.pop()!.length + 1;
      parts.push(wildcard);
      break;
    }
    parts.push(part);
    length += part.length;
  }
  return parts.length === 0 ? '*/*' : parts.join(',');
}

/** Sends the requests of an engine, and counts them. */
export class HttpClient {
  requests = 0;

  async fetch(url: string, init: Init, context: QueryContext): Promise<Response> {
    const response = await this.#withBodyRetry(url, init, context);
    if (response.status !== 404 || !context.recoverBrokenLinks) return response;
    // The Wayback Machine may have a copy of the page.
    const archived = await this.#withRetry(`http://wayback.archive-it.org/${url}`, init, context);
    const [best, other] = archived.status === 200 ? [archived, response] : [response, archived];
    await other.body?.cancel();
    return best;
  }

  /** Repeats a request if its body breaks off. For that, the body has to be read before it is passed on. */
  async #withBodyRetry(url: string, init: Init, context: QueryContext): Promise<Response> {
    const retries = context.httpRetryBodyCount ?? 0;
    const allowed = context.httpRetryBodyAllowUnsafe || (isRepeatable(init) && REPEATABLE_METHODS.has(methodOf(init)));
    if (retries < 1 || !allowed) return this.#withRetry(url, init, context);
    for (let attempt = 0; ; attempt++) {
      const response = await this.#withRetry(url, init, context);
      if (!response.ok || !response.body) return response;
      try {
        const body = await response.arrayBuffer();
        const { status, statusText, headers } = response;
        return Object.defineProperty(new Response(body, { status, statusText, headers }), 'url', { value: response.url });
      } catch (error) {
        if (attempt >= retries || context.httpAbortSignal?.aborted) throw error;
        context.log?.debug('Retrying response body stream after error', { url, currentAttempt: `${attempt + 1} / ${retries + 1}` });
        await sleep(context.httpRetryBodyDelayFallback ?? 0);
      }
    }
  }

  async #withRetry(url: string, init: Init, context: QueryContext): Promise<Response> {
    const attempts = Math.max(0, context.httpRetryCount ?? OVERLOAD_RETRIES) + 1;
    // Without a number, or with zero, an answer that is an error is for the caller to read.
    const forced = context.httpRetryCount || undefined;
    const fallbackDelay = context.httpRetryDelayFallback ?? (forced === undefined ? OVERLOAD_DELAY : 0);
    const repeatable = isRepeatable(init);
    let failure: unknown;
    for (let attempt = 1; attempt <= attempts; attempt++) {
      const last = attempt === attempts;
      let response: Response;
      try {
        response = await this.#once(url, init, context);
      } catch (error) {
        const lost = forced === undefined ? isConnectionLost(error) : true;
        const mayRepeat = repeatable && REPEATABLE_METHODS.has(methodOf(init)) && !init.signal?.aborted && !context.httpAbortSignal?.aborted;
        if (last || !lost || !mayRepeat || (error as Error).name === 'TimeoutError') throw error;
        context.log?.debug('Request failed without response', { url, error: (error as Error).message, currentAttempt: `${attempt} / ${attempts}` });
        failure = error;
        continue;
      }
      const { status } = response;
      const overloaded = status === 429 || status === 503 || (status === 405 && response.headers.has('retry-after'));
      if (forced === undefined) {
        if (!overloaded || last || !repeatable) return response;
      } else {
        if (response.ok) return response;
        const again = overloaded || status === 504 || (context.httpRetryStatusCodes?.includes(status) ?? false);
        failure = new Error(`Request failed: ${url} (HTTP status ${status})`);
        if (!again) break;
        if (last) continue;
      }
      const delay = overloaded ? retryDelay(response) ?? fallbackDelay : fallbackDelay;
      if (context.httpRetryDelayLimit && delay > context.httpRetryDelayLimit) {
        context.log?.warn('Requested delay exceeds the limit', { url, delay, delayLimit: context.httpRetryDelayLimit, currentAttempt: `${attempt} / ${attempts}` });
        if (forced === undefined) return response;
        break;
      }
      context.log?.debug('Server temporarily unavailable', { url, status, delay, currentAttempt: `${attempt} / ${attempts}` });
      await response.body?.cancel();
      await sleep(delay);
    }
    throw failure;
  }

  async #once(input: string, init: Init, context: QueryContext): Promise<Response> {
    const headers = new Headers(init.headers);
    if (inBrowser()) headers.delete('user-agent');
    else if (!headers.has('user-agent')) headers.set('user-agent', 'sparq-comunica-compat');
    if (context.httpAuth) headers.set('authorization', `Basic ${toBase64(context.httpAuth)}`);
    if (context.datetime) headers.set('accept-datetime', context.datetime.toUTCString());

    let url = input;
    let request: Init = {
      method: 'GET',
      ...init,
      headers,
      ...(context.httpIncludeCredentials ? { credentials: 'include' } : {}),
      ...(init.body ? { duplex: 'half' } : {}),
    };
    if (context.httpProxyHandler) {
      const proxied = await context.httpProxyHandler.getProxy({ url, init: request });
      url = proxied.url;
      request = proxied.init ?? request;
    }

    const signals = [request.signal, context.httpAbortSignal].filter((signal) => signal !== undefined && signal !== null);
    let timer: ReturnType<typeof setTimeout> | undefined;
    if (context.httpTimeout) {
      const controller = new AbortController();
      signals.push(controller.signal);
      timer = setTimeout(() => {
        const error = new Error(`Fetch timed out for ${new URL(url).href} after ${context.httpTimeout} ms`);
        error.name = 'TimeoutError';
        controller.abort(error);
      }, context.httpTimeout);
    }
    if (signals.length > 0) request.signal = signals.length === 1 ? signals[0]! : AbortSignal.any(signals);

    this.requests++;
    context.log?.info(`Requesting ${url}`, { headers: Object.fromEntries(headers), method: request.method });
    let response: Response;
    try {
      response = await (context.fetch ?? fetch)(url, request);
    } catch (error) {
      clearTimeout(timer);
      throw error;
    }
    if (timer !== undefined) {
      if (context.httpBodyTimeout && response.body) (timer as { unref?: () => void }).unref?.();
      else clearTimeout(timer);
    }
    response = standard(response);
    return context.datetime ? this.#memento(response, context) : response;
  }

  /** Follows the link to an older version of a page. */
  async #memento(response: Response, context: QueryContext): Promise<Response> {
    if (response.headers.has('memento-datetime')) return response;
    const gate = linkTo(response.headers.get('link'), 'timegate');
    if (!gate) return response;
    await response.body?.cancel();
    const { datetime, ...others } = context;
    const headers = { 'accept-datetime': datetime!.toUTCString() };
    return this.#once(new URL(gate, response.url || undefined).href, { headers }, others);
  }
}

/** Replacements for fetch() can give a body that is a stream of Node.js. */
function standard(response: Response): Response {
  const body = response.body as unknown as AsyncIterable<Uint8Array | string> & { getReader?: unknown } | null;
  if (!body || typeof body.getReader === 'function') return response;
  const chunks = body[Symbol.asyncIterator]();
  const encoder = new TextEncoder();
  const stream = new ReadableStream<Uint8Array>({
    async pull(controller) {
      const { done, value } = await chunks.next();
      if (done) controller.close();
      else controller.enqueue(typeof value === 'string' ? encoder.encode(value) : value);
    },
    async cancel() {
      await chunks.return?.();
    },
  });
  const { status, statusText, headers, url } = response;
  return Object.defineProperty(new Response(stream, { status, statusText: statusText ?? '', headers }), 'url', { value: url ?? '' });
}

const methodOf = (init: Init): string => (init.method ?? 'GET').toUpperCase();

/** Whether the body of a request can be sent a second time. */
function isRepeatable({ body }: Init): boolean {
  return body === undefined || body === null || typeof body === 'string' || body instanceof URLSearchParams;
}

function isConnectionLost(error: unknown): boolean {
  for (let current = error as { code?: string; message?: string; cause?: unknown } | undefined; current; current = current.cause as typeof current) {
    if (CONNECTION_LOST.has(current.code ?? '') || current.message?.includes('GOAWAY')) return true;
  }
  return false;
}

/** The delay in milliseconds that a server asks for, as a number of seconds or as a date. */
function retryDelay(response: Response): number | undefined {
  const value = response.headers.get('retry-after');
  if (!value) return undefined;
  if (/^\d+$/.test(value.trim())) return Number(value) * 1000;
  const date = Date.parse(value);
  return Number.isNaN(date) ? undefined : Math.max(0, date - Date.now());
}

const sleep = (delay: number): Promise<void> | undefined =>
  (delay > 0 ? new Promise((resolve) => setTimeout(resolve, delay)) : undefined);

function toBase64(text: string): string {
  return btoa(Array.from(new TextEncoder().encode(text), (byte) => String.fromCharCode(byte)).join(''));
}

/** Finds the target of a relation in a `Link` header. */
export function linkTo(header: string | null, relation: string): string | undefined {
  for (const [, target, parameters] of (header ?? '').matchAll(/<([^>]*)>([^<]*)/g)) {
    const rel = /;\s*rel\s*=\s*(?:"([^"]*)"|([^\s;,]+))/i.exec(parameters!);
    if (rel && (rel[1] ?? rel[2])!.split(/\s+/).includes(relation)) return target;
  }
  return undefined;
}

/**
 * The options for a page that another page links to. The password for one server is not for others,
 * and it is not sent without encryption if the first page had it.
 */
export function contextForLink(from: string, to: string, context: QueryContext): QueryContext {
  if (context.httpAuth === undefined) return context;
  const [source, target] = [new URL(from), new URL(to, from)];
  if (source.hostname === target.hostname && (target.protocol === 'https:' || source.protocol === 'http:')) return context;
  const { httpAuth: _, ...others } = context;
  return others;
}

/** Moves a user name and password in a URL to the options, because fetch() refuses such URLs. */
export function splitCredentials(url: string): { url: string; httpAuth?: string } {
  if (!/^https?:\/\/[^/?#]*@/i.test(url)) return { url };
  const parsed = new URL(url);
  const httpAuth = `${decodeURIComponent(parsed.username)}:${decodeURIComponent(parsed.password)}`;
  parsed.username = '';
  parsed.password = '';
  return { url: parsed.href, httpAuth };
}
