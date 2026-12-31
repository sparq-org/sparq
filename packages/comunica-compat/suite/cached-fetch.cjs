/**
 * Takes the place of `test/util.ts` of Comunica: answers from the responses that Comunica keeps
 * in `test/networkCache`, under the same names, and never asks the network.
 */
const { createHash } = require('node:crypto');
const { existsSync, readFileSync } = require('node:fs');
const path = require('node:path');

const cache = path.join(process.env.COMUNICA_WORK, 'engines/query-sparql/test/networkCache');

function fileOf(url, options) {
  const entries = Object.entries(options).filter(([, value]) => value !== undefined).sort(([a], [b]) => a.localeCompare(b));
  return path.join(cache, createHash('md5').update(JSON.stringify([url, entries])).digest('hex'));
}

exports.fetch = async function fetch(input, init = {}) {
  const { 'user-agent': _, 'accept-encoding': __, ...headers } = Object.fromEntries(new Headers(init.headers));
  const { method, signal, duplex, ...rest } = init;
  // Comunica also passes these, which are part of the names in its cache.
  const options = { ...rest, headers: { ...headers, 'accept-encoding': 'br,gzip,deflate' }, agent: null, keepalive: true };
  if (options.body instanceof URLSearchParams) options.body = {};
  const candidates = [options, { ...options, method: method ?? 'GET' }, { ...options, method, signal: {} }, { ...options, signal: {} }]
    .map((candidate) => fileOf(String(input), candidate));
  const found = candidates.find((file) => existsSync(file));
  if (!found) {
    throw new Error(`Not in the network cache of Comunica: ${method ?? 'GET'} ${input} ${JSON.stringify(headers)} ${String(init.body ?? '')}`);
  }
  const { content, ...response } = JSON.parse(readFileSync(found, 'utf8'));
  return new Response(content, response);
};
