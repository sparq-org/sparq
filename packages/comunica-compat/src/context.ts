/** Reading the context argument, in every form that Comunica takes. */
import type { QueryContext } from './types.js';

/**
 * Comunica also takes its internal key names, both in plain objects and in `ActionContext`
 * objects. The names that differ from `@comunica/actor-init-query:<option>` are listed here.
 */
const LONG_NAMES: Record<string, keyof QueryContext> = {
  '@comunica/actor-init-query:querySourcesUnidentified': 'sources',
  '@comunica/bus-rdf-update-quads:destination': 'destination',
  '@comunica/core:log': 'log',
  '@comunica/bus-http:include-credentials': 'httpIncludeCredentials',
  '@comunica/bus-http:auth': 'httpAuth',
  '@comunica/bus-http:fetch': 'fetch',
  '@comunica/bus-http:http-timeout': 'httpTimeout',
  '@comunica/bus-http:http-body-timeout': 'httpBodyTimeout',
  '@comunica/bus-http:http-retry-count': 'httpRetryCount',
  '@comunica/bus-http:http-retry-delay-fallback': 'httpRetryDelayFallback',
  '@comunica/bus-http:http-retry-delay-limit': 'httpRetryDelayLimit',
  '@comunica/bus-http:http-retry-status-codes': 'httpRetryStatusCodes',
  '@comunica/bus-http:http-retry-body-count': 'httpRetryBodyCount',
  '@comunica/bus-http:http-retry-body-delay-fallback': 'httpRetryBodyDelayFallback',
  '@comunica/bus-http:http-retry-body-allow-unsafe': 'httpRetryBodyAllowUnsafe',
  '@comunica/bus-http:http-abort-controller': 'httpAbortSignal',
  '@comunica/bus-http:recover-broken-links': 'recoverBrokenLinks',
  '@comunica/bus-http-wayback:recover-broken-links': 'recoverBrokenLinks',
  '@comunica/actor-http-memento:datetime': 'datetime',
  '@comunica/actor-http-proxy:httpProxyHandler': 'httpProxyHandler',
  '@comunica/bus-query-operation:readOnly': 'readOnly',
  '@comunica/bus-query-operation:unionDefaultGraph': 'unionDefaultGraph',
  '@comunica/bus-rdf-serialize:rdfSerializationPrefixes': 'rdfSerializationPrefixes',
};
const INIT_PREFIX = '@comunica/actor-init-query:';

interface ActionContextLike {
  toJS(): Record<string, unknown>;
}

export function readContext(context: unknown): QueryContext {
  if (context === undefined || context === null) return {};
  const entries = typeof (context as Partial<ActionContextLike>).toJS === 'function'
    ? (context as ActionContextLike).toJS()
    : context as Record<string, unknown>;
  const result: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(entries)) {
    if (value === undefined) continue;
    result[LONG_NAMES[key] ?? (key.startsWith(INIT_PREFIX) ? key.slice(INIT_PREFIX.length) : key)] = value;
  }
  return result as QueryContext;
}
