import assert from 'node:assert/strict';
import { test } from 'node:test';
import { parties } from '../src/api.js';

function harness() {
  const posts = [];
  const { openVerifier } = parties((receive, fail) => ({
    post(message) {
      const { id, op } = structuredClone(message);
      if (op === 'ready') queueMicrotask(() => receive({ id }));
      else posts.push({ ...message, send: (reply) => receive({ id, ...reply }), fail });
    },
    stop() {},
    idle() {},
  }));
  const open = (maxPending, accept = () => 'accepted') =>
    openVerifier({ store: { accept }, maxPending });
  return { posts, open };
}

test('the verifier reserves capacity through the replay decision and final reply', async () => {
  const { posts, open } = harness();
  const entries = [];
  const verifier = await open(1, (entry) => {
    entries.push(entry);
    return 'accepted';
  });
  const answer = verifier.verify({ carrier: 'request' }, 'presentation');
  const busy = verifier.statusDigest('list');
  assert.equal(posts.length, 1);
  await assert.rejects(busy, { code: 'Busy' });
  await posts[0].send({ question: 'entry' });
  assert.deepEqual(entries, ['entry']);
  assert.equal(posts[1].answer, 'accepted');
  await assert.rejects(verifier.explain({}), { code: 'Busy' });
  await posts[0].send({ value: 'answer' });
  assert.equal(await answer, 'answer');
  const next = verifier.statusDigest('list');
  await posts[2].send({ value: 'digest' });
  assert.equal(await next, 'digest');
  verifier.close();
});

test('only positive safe integer limits are accepted', async () => {
  for (const limit of [0, -1, 1.5, null, Infinity, '2', 2 ** 53]) {
    await assert.rejects(harness().open(limit), TypeError);
  }
});

test('capacity returns after worker errors, restart and cloning errors', async () => {
  const { posts, open } = harness();
  const verifier = await open(1);
  await assert.rejects(verifier.explain({ callback() {} }), { name: 'DataCloneError' });
  const reported = verifier.statusDigest('list');
  await posts[0].send({ error: 'Encoding' });
  await assert.rejects(reported, { code: 'Encoding' });
  const interrupted = verifier.statusDigest('list');
  posts[1].fail('worker stopped');
  await assert.rejects(interrupted, { code: 'Engine' });
  const restarted = verifier.statusDigest('list');
  assert.equal(posts.length, 3);
  verifier.close();
  await assert.rejects(restarted, { code: 'Closed' });
  await assert.rejects(verifier.statusDigest('list'), { code: 'Closed' });
});

test('each verifier has its own budget and omitting the option keeps parallel calls', async () => {
  const { posts, open } = harness();
  const limited = await open(2);
  const original = await open();
  const calls = [limited, original, limited, original, original].map((v) => v.statusDigest('list'));
  await assert.rejects(limited.statusDigest('list'), { code: 'Busy' });
  assert.equal(posts.length, calls.length);
  for (const [value, post] of posts.entries()) await post.send({ value });
  assert.deepEqual(await Promise.all(calls), [0, 1, 2, 3, 4]);
  limited.close();
  original.close();
});
