// The worker's life, with a thread that the test controls.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { Engine } from '../src/engine.js';
import { serve } from '../src/worker.js';

/** Bindings whose `explainTemplate` traps when a test asks for it. */
const bindings = {
  explainTemplate(template) {
    if (JSON.parse(template).trap) throw new WebAssembly.RuntimeError('unreachable');
    return template;
  },
  statusSnapshotDigest() {
    throw new Error('Encoding');
  },
};

function engine() {
  const threads = [];
  const made = new Engine((receive, fail) => {
    const thread = { stopped: false, idles: [], fail };
    const handle = serve(bindings, (message) => thread.stopped || receive(message));
    threads.push(thread);
    return {
      post: (message) => setImmediate(() => thread.stopped || handle(structuredClone(message))),
      stop: () => (thread.stopped = true),
      idle: (yes) => thread.idles.push(yes),
    };
  });
  return { engine: made, threads };
}

test('a trap ends the worker and every open call, and the next call starts another', async () => {
  const { engine: made, threads } = engine();
  const calls = [made.call('explain', { trap: true }), made.call('explain', { a: 1 })];
  const results = await Promise.allSettled(calls);
  assert.deepEqual(results.map(({ reason }) => reason?.code), ['Engine', 'Engine']);
  assert.match(results[0].reason.message, /unreachable/);
  assert.equal(threads[0].stopped, true);
  assert.deepEqual(await made.call('explain', { a: 2 }), { a: 2 });
  assert.equal(threads.length, 2);
  // A late event of the old worker changes nothing.
  threads[0].fail('exit code 1');
  assert.deepEqual(await made.call('explain', { a: 3 }), { a: 3 });
  assert.equal(threads.length, 2);
});

test('a reported error keeps the worker', async () => {
  const { engine: made, threads } = engine();
  await assert.rejects(made.call('statusDigest', {}), { code: 'Encoding' });
  assert.deepEqual(await made.call('explain', { a: 1 }), { a: 1 });
  assert.equal(threads.length, 1);
  assert.deepEqual(threads[0].idles, [false, true, false, true]);
});

test('no trace of a query stays in the worker, also after a refusal', async () => {
  let forgotten = 0;
  const handle = serve(
    {
      forgetKeys: () => forgotten++,
      HolderRequest: {
        read() {
          throw new Error('Refused');
        },
      },
    },
    () => {},
  );
  await handle({ id: 0, op: 'read', input: { carrier: '{}', issuers: [] } });
  await handle({ id: 1, op: 'prepare', input: { carrier: '{}', issuers: [] } });
  assert.equal(forgotten, 2);
});

test('closing rejects open and later calls', async () => {
  const { engine: made, threads } = engine();
  const open = made.call('explain', {});
  made.close();
  await assert.rejects(open, { code: 'Closed' });
  await assert.rejects(made.call('explain', {}), { code: 'Closed' });
  assert.equal(threads[0].stopped, true);
  assert.equal(threads.length, 1);
});

test('a value that cannot be sent rejects its own call only', async () => {
  const { engine: made } = engine();
  const fails = new Engine(() => ({
    post: (message) => structuredClone(message),
    stop() {},
    idle() {},
  }));
  await assert.rejects(fails.call('explain', { f() {} }), { name: 'DataCloneError' });
  assert.deepEqual(await made.call('explain', { a: 1 }), { a: 1 });
});
