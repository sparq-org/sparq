import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { test } from 'node:test';
import { openTrustListCache } from '../src/node.js';

const url = 'https://list.example/issuers';
const digest = (text) => 'u' + createHash('sha256').update(text).digest('base64url');
const content = (text) => 'u' + Buffer.from(text).toString('base64url');

test('one exact-size entry, isolated results and replacement on rotation', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', async () => new Response(current));
  let current = 'first';
  const cache = openTrustListCache({ maxBytes: 5 });
  const first = await cache.load(url, digest(current));
  first.content = '';
  assert.deepEqual(await cache.load(url, digest(current)), { url, content: content(current) });
  assert.equal(fetch.mock.callCount(), 1);
  current = 'next';
  assert.equal((await cache.load(url, digest(current))).content, content(current));
  current = 'first';
  await cache.load(url, digest(current));
  assert.equal(fetch.mock.callCount(), 3);
});

test('stop a streamed download at the budget and allow a later retry', async (t) => {
  let cancelled = false;
  const stream = new ReadableStream({
    pull(controller) { controller.enqueue(new Uint8Array(3)); },
    cancel() { cancelled = true; },
  });
  const fetch = t.mock.method(globalThis, 'fetch', async () => new Response(stream));
  const cache = openTrustListCache({ maxBytes: 5 });
  const pending = cache.load(url, digest('first'));
  await assert.rejects(cache.load(url, digest('first')), { code: 'Busy' });
  await assert.rejects(pending, RangeError);
  assert.ok(cancelled);
  fetch.mock.mockImplementation(async () => new Response('first'));
  assert.equal((await cache.load(url, digest('first'))).content, content('first'));
});

test('an out-of-date response never replaces a matching cached list', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', async () => new Response('old'));
  const cache = openTrustListCache({ maxBytes: 10 });
  await cache.load(url, digest('old'));
  await assert.rejects(cache.load(url, digest('new')), /digest/);
  await cache.load(url, digest('old'));
  assert.equal(fetch.mock.callCount(), 2);
});

test('the budget respects the existing trust-list ceiling', () => {
  for (const maxBytes of [0, 1.5, 131073]) {
    assert.throws(() => openTrustListCache({ maxBytes }), RangeError);
  }
});

test('the URL is part of the pin and aborting a hit leaves the entry usable', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', async () => new Response('first'));
  const cache = openTrustListCache({ maxBytes: 5 });
  const pin = digest('first');
  await cache.load(url, pin);
  const next = url + '/next';
  assert.equal((await cache.load(next, pin)).url, next);
  await assert.rejects(cache.load(next, pin, AbortSignal.abort()), { name: 'AbortError' });
  assert.equal((await cache.load(next, pin)).content, content('first'));
  assert.equal(fetch.mock.callCount(), 2);
  const [target, options] = fetch.mock.calls[1].arguments;
  assert.equal(target, next);
  assert.equal(options.redirect, 'error');
  assert.equal(options.credentials, 'omit');
  assert.equal(options.cache, 'no-store');
});

test('a partial response is cancelled and never cached', async (t) => {
  const response = new Response('first', { status: 206 });
  const fetch = t.mock.method(globalThis, 'fetch', async () => response);
  const cache = openTrustListCache({ maxBytes: 5 });
  await assert.rejects(cache.load(url, digest('first')), /complete issuer list/);
  assert.ok(response.bodyUsed);
  fetch.mock.mockImplementation(async () => new Response('first'));
  await cache.load(url, digest('first'));
  assert.equal(fetch.mock.callCount(), 2);
});
