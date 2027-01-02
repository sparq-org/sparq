// [FABLE-5] #2323: unit tests for the transport-agnostic pod dispatcher (createPodDispatcher).
//
// These exercise the real dispatch logic in src/dispatch.js with stubbed pods — no wasm binary
// and no listener socket. The node:http shell over the same dispatcher is covered by
// trap-recovery.test.mjs; the Fastify plugin over it by fastify.test.mjs.
//
// Non-vacuity: the trap-recycle assertion fails when the recycle assignment is removed from
// createPodDispatcher (both requests then answer 503, not 503 then 200), and the 413 assertion
// fails when the pre-buffered ceiling check is removed from normalizeDispatchBody (the stub pod
// then receives the oversized body and answers 200).
import assert from 'node:assert/strict';
import test from 'node:test';

import { createPodDispatcher } from '../src/dispatch.js';
import { MAX_BODY_BYTES } from '../src/http.js';

function fakePod(handleFn) {
  return {
    freed: false,
    handleRequest: handleFn,
    free() { this.freed = true; },
  };
}

function okResponse(bodyText = 'ok\n', headers = ['content-type', 'text/plain; charset=utf-8']) {
  return {
    status: 200,
    headers,
    body: new Uint8Array(Buffer.from(bodyText)),
    freed: false,
    free() { this.freed = true; },
  };
}

const anonymous = { authenticate: async () => undefined };

test('dispatch forwards method/url/flat headers/body and copies + frees the wasm response', async () => {
  const seen = {};
  const wasmResponse = okResponse('ok\n', ['link', '<a>; rel="type"', 'link', '<b>; rel="type"']);
  const pod = fakePod(async (method, url, headers, body, webid) => {
    Object.assign(seen, { body, headers, method, url, webid });
    return wasmResponse;
  });
  const { dispatch, free } = createPodDispatcher(() => pod, {
    authenticate: async () => 'https://id.example/alice#me',
  });

  const result = await dispatch({
    method: 'PUT',
    url: '/card?keep=query',
    rawHeaders: ['Accept', 'text/turtle', 'Accept', 'text/html'],
    body: 'turtle bytes',
  });

  assert.equal(seen.method, 'PUT');
  assert.equal(seen.url, '/card?keep=query', 'origin-form target incl. query reaches the pod');
  assert.deepEqual(
    seen.headers,
    ['Accept', 'text/turtle', 'Accept', 'text/html'],
    'repeated request headers stay repeated flat pairs',
  );
  assert.equal(Buffer.from(seen.body).toString(), 'turtle bytes');
  assert.equal(seen.webid, 'https://id.example/alice#me');

  assert.equal(result.status, 200);
  assert.deepEqual(
    result.headers,
    ['link', '<a>; rel="type"', 'link', '<b>; rel="type"'],
    'repeated response headers stay repeated flat pairs',
  );
  assert.ok(Buffer.isBuffer(result.body));
  assert.equal(result.body.toString(), 'ok\n');
  assert.equal(wasmResponse.freed, true, 'the wasm response is freed after the copy');
  free();
});

test('authenticate receives a request view with method/url/headers/headersDistinct', async () => {
  let view;
  const pod = fakePod(async () => okResponse());
  const { dispatch, free } = createPodDispatcher(() => pod, {
    authenticate: async (request) => { view = request; return undefined; },
  });

  await dispatch({
    method: 'GET',
    url: '/private?x=1',
    rawHeaders: ['Authorization', 'DPoP token', 'DPoP', 'proof', 'Accept', 'a', 'Accept', 'b'],
  });

  assert.equal(view.method, 'GET');
  assert.equal(view.url, '/private?x=1');
  assert.deepEqual(view.headersDistinct.authorization, ['DPoP token']);
  assert.deepEqual(view.headersDistinct.accept, ['a', 'b'], 'repeats preserved distinctly');
  assert.equal(view.headers.dpop, 'proof');
  free();
});

test('field names from Object.prototype are ordinary request headers', async () => {
  const views = [];
  const { dispatch, free } = createPodDispatcher(() => fakePod(async () => okResponse()), {
    authenticate: (request) => { views.push(request); },
  });
  const rawHeaders = ['Constructor', 'a', '__proto__', 'b', '__proto__', 'c'];
  assert.equal((await dispatch({ rawHeaders })).status, 200);
  const [view] = views;
  assert.deepEqual(Object.entries(view.headers), [['constructor', 'a'], ['__proto__', 'b']]);
  assert.deepEqual(Object.entries(view.headersDistinct), [['constructor', ['a']], ['__proto__', ['b', 'c']]]);
  free();
});

test('an absolute-form target reaches the authenticator and the pod in origin form', async () => {
  const seen = [];
  const pod = fakePod(async (_method, url) => { seen.push(url); return okResponse(); });
  const { dispatch, free } = createPodDispatcher(() => pod, {
    authenticate: ({ url }) => { seen.push(url); },
  });
  for (const [target, expected] of [
    ['http://pod.example/card?x=1', '/card?x=1'],
    ['HTTPS://elsewhere.example:8443/card', '/card'],
    ['http://[::1]:8080/a/../card?q=%2F', '/a/../card?q=%2F'],
    ['http://pod.example', '/'],
    ['http://pod.example?x=http://y/', '/?x=http://y/'],
    ['/card?next=http://pod.example/', '/card?next=http://pod.example/'],
    ['*', '*'],
  ]) {
    await dispatch({ url: target });
    assert.deepEqual(seen.splice(0), [expected, expected], target);
  }
  free();
});

test('a malformed HTTP authority is a bad target, even with a valid path', async () => {
  const seen = [];
  const pod = fakePod(async (_method, url) => { seen.push(url); return okResponse(); });
  const { dispatch, free } = createPodDispatcher(() => pod, anonymous);
  try {
    for (const url of ['http://', 'http:///card', 'https://?q=x', 'http://pod.test:bad/card',
      'http://pod.test:65536/', 'http://[::1/card', 'http://bad host/']) {
      assert.equal((await dispatch({ url })).status, 400, url);
    }
    assert.deepEqual(seen, []);
  } finally {
    free();
  }
});

test('pages of other origins can read the answers that the host makes', async () => {
  const { dispatch, free } = createPodDispatcher(
    () => fakePod(async () => { throw new Error('refused'); }),
    anonymous,
  );
  const rawHeaders = ['Origin', 'https://app.example'];
  for (const [status, request] of [
    [413, { method: 'PUT', rawHeaders, body: Buffer.alloc(MAX_BODY_BYTES + 1) }],
    [500, { rawHeaders }],
  ]) {
    const result = await dispatch(request);
    assert.equal(result.status, status);
    assert.deepEqual(result.headers, [
      'content-type', 'text/plain; charset=utf-8',
      'access-control-allow-origin', 'https://app.example',
      'access-control-allow-credentials', 'true',
      'vary', 'Origin',
    ]);
  }
  free();
});

test('an answer without a body has no content-length', async () => {
  for (const [status, kept] of [[204, false], [304, false], [200, true]]) {
    const pod = fakePod(async () => ({
      ...okResponse('', ['etag', '"content-length"', 'Content-Length', '0', 'vary', 'Origin']),
      status,
    }));
    const { dispatch, free } = createPodDispatcher(() => pod, anonymous);
    const { headers } = await dispatch({});
    assert.deepEqual(
      headers,
      ['etag', '"content-length"', ...(kept ? ['Content-Length', '0'] : []), 'vary', 'Origin'],
    );
    free();
  }
});

test('an oversized pre-buffered body answers the host 413 shape without reaching the pod', async () => {
  let handled = 0;
  const pod = fakePod(async () => { handled += 1; return okResponse(); });
  const { dispatch, free } = createPodDispatcher(() => pod, anonymous);

  const result = await dispatch({
    method: 'PUT',
    url: '/big',
    body: Buffer.alloc(MAX_BODY_BYTES + 1),
  });

  assert.equal(result.status, 413);
  assert.deepEqual(result.headers, ['content-type', 'text/plain; charset=utf-8']);
  assert.equal(result.body.toString(), 'request body too large\n');
  assert.equal(handled, 0, 'the pod never sees an oversized body');

  const exact = await dispatch({ method: 'PUT', url: '/fits', body: Buffer.alloc(MAX_BODY_BYTES) });
  assert.equal(exact.status, 200, 'a body of exactly MAX_BODY_BYTES is admitted');
  free();
});

test('a wasm trap answers 503, frees the poisoned pod, and recycles for the next dispatch', async () => {
  const pod1 = fakePod(async () => { throw new WebAssembly.RuntimeError('unreachable'); });
  const pod2 = fakePod(async () => okResponse());
  const pods = [pod1, pod2];
  let makeCount = 0;
  const { dispatch, free } = createPodDispatcher(() => { makeCount += 1; return pods.shift(); }, anonymous);

  const trapped = await dispatch({ url: '/trigger-trap' });
  assert.equal(trapped.status, 503, 'a wasm trap answers 503');
  assert.equal(trapped.body.toString(), 'server temporarily unavailable (wasm trap)\n');
  assert.equal(pod1.freed, true, 'the poisoned pod is freed on trap');
  assert.equal(makeCount, 2, 'the factory supplies the replacement instance');

  const ok = await dispatch({ url: '/any-path' });
  assert.equal(ok.status, 200, 'the next dispatch is served by the fresh instance');
  assert.equal(pod2.freed, false);
  free();
  assert.equal(pod2.freed, true, 'free() releases the current (recycled) pod');
});

test('overlapping requests: a stale trap neither frees nor displaces the healthy replacement', async () => {
  // Both requests start on pod A. The fast one traps first and installs pod B; the slow one
  // then traps on the already-retired pod A — that stale trap must not invoke the factory
  // again, must not free pod B, and pod A is freed only after its in-flight request returned.
  let releaseSlow;
  const slowGate = new Promise((resolve) => { releaseSlow = resolve; });
  const podA = fakePod(async (method, url) => {
    if (url === '/slow-trap') await slowGate;
    throw new WebAssembly.RuntimeError('unreachable');
  });
  const podB = fakePod(async () => okResponse());
  const pods = [podA, podB];
  let makeCount = 0;
  const { dispatch, free } = createPodDispatcher(() => { makeCount += 1; return pods.shift(); }, anonymous);

  const slow = dispatch({ url: '/slow-trap' }); // in flight on pod A
  const fast = await dispatch({ url: '/fast-trap' }); // traps, retires A, installs B
  assert.equal(fast.status, 503);
  assert.equal(makeCount, 2, 'the fast trap installs the replacement pod');
  assert.equal(podA.freed, false, 'pod A is not freed while the slow request still runs on it');

  releaseSlow();
  const slowResult = await slow;
  assert.equal(slowResult.status, 503, 'the stale trap still answers 503');
  assert.equal(makeCount, 2, 'the stale trap does not invoke the factory again');
  assert.equal(podB.freed, false, 'the stale trap does not free the healthy replacement');
  assert.equal(podA.freed, true, 'pod A is freed once its last in-flight request returned');

  const ok = await dispatch({ url: '/any-path' });
  assert.equal(ok.status, 200, 'later requests are served by the replacement');
  free();
  assert.equal(podB.freed, true);
});

test('overlapping requests: a concurrent success completes on the retired, still-unfreed pod', async () => {
  let releaseSlow;
  const slowGate = new Promise((resolve) => { releaseSlow = resolve; });
  const podA = fakePod(async (method, url) => {
    if (url === '/slow-ok') {
      await slowGate;
      return okResponse('slow ok\n');
    }
    throw new WebAssembly.RuntimeError('unreachable');
  });
  const podB = fakePod(async () => okResponse());
  const pods = [podA, podB];
  const { dispatch, free } = createPodDispatcher(() => pods.shift(), anonymous);

  const slow = dispatch({ url: '/slow-ok' }); // in flight on pod A
  const trapped = await dispatch({ url: '/trap' }); // retires A, installs B
  assert.equal(trapped.status, 503);
  assert.equal(podA.freed, false, 'the retired pod stays live while a request executes on it');

  releaseSlow();
  const slowResult = await slow;
  assert.equal(slowResult.status, 200, 'the in-flight success completes on the unfreed instance');
  assert.equal(slowResult.body.toString(), 'slow ok\n');
  assert.equal(podA.freed, true, 'pod A is freed after its last in-flight request completed');
  assert.equal(podB.freed, false);
  free();
  assert.equal(podB.freed, true);
});

test('a failed post-trap recreation fails closed and never re-invokes the poisoned pod', async () => {
  let handled = 0;
  const pod1 = fakePod(async () => { handled += 1; throw new WebAssembly.RuntimeError('unreachable'); });
  const pod2 = fakePod(async () => okResponse());
  const factories = [
    () => pod1,
    () => { throw new Error('allocation failed'); }, // the recreation inside the trap branch
    () => { throw new Error('allocation failed'); }, // the retry on the next dispatch
    () => pod2,
  ];
  const { dispatch, free } = createPodDispatcher(() => factories.shift()(), anonymous);

  const trapped = await dispatch({ url: '/trigger-trap' });
  assert.equal(trapped.status, 503, 'the trap itself answers 503 even when recreation fails');
  assert.equal(pod1.freed, true, 'the poisoned pod is still freed');

  const unavailable = await dispatch({ url: '/while-broken' });
  assert.equal(unavailable.status, 503, 'while the factory keeps failing, dispatch fails closed');
  assert.equal(handled, 1, 'the freed, poisoned pod is never invoked again');

  const recovered = await dispatch({ url: '/after-recovery' });
  assert.equal(recovered.status, 200, 'dispatch recovers deterministically once the factory succeeds');
  assert.equal(handled, 1);
  free();
  assert.equal(pod2.freed, true);
});

test('free() after a failed post-trap recreation is a no-op, not a crash', async () => {
  const pod = fakePod(async () => { throw new WebAssembly.RuntimeError('unreachable'); });
  const factories = [() => pod, () => { throw new Error('allocation failed'); }];
  const { dispatch, free } = createPodDispatcher(() => factories.shift()(), anonymous);
  await dispatch({ url: '/trigger-trap' });
  free(); // no live instance — must not throw
  await assert.rejects(() => dispatch({ url: '/late' }), /after free\(\)/);
});

test('a non-trap pod error answers 500 and does NOT recycle the instance', async () => {
  let makeCount = 0;
  const pod = fakePod(async () => { throw new Error('internal logic error'); });
  const { dispatch, free } = createPodDispatcher(() => { makeCount += 1; return pod; }, anonymous);

  const result = await dispatch({ url: '/any' });
  assert.equal(result.status, 500);
  assert.equal(result.body.toString(), 'internal server error\n');
  assert.equal(makeCount, 1, 'the factory is not called again on a non-trap error');
  assert.equal(pod.freed, false, 'the pod is not freed on a non-trap error');
  free();
});

test('free() is idempotent and dispatch afterwards throws a caller error', async () => {
  const pod = fakePod(async () => okResponse());
  const { dispatch, free } = createPodDispatcher(() => pod, anonymous);
  free();
  free();
  assert.equal(pod.freed, true);
  await assert.rejects(() => dispatch({ url: '/late' }), /after free\(\)/);
});

test('malformed dispatch calls throw to the caller instead of masking as 500', async () => {
  const pod = fakePod(async () => okResponse());
  const { dispatch, free } = createPodDispatcher(() => pod, anonymous);
  await assert.rejects(() => dispatch({ rawHeaders: ['odd'] }), TypeError);
  await assert.rejects(() => dispatch({ body: 42 }), TypeError);
  free();
});
