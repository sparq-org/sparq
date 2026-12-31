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
  return { posts, open: (maxPending, accept = () => true) => openVerifier({ store: { accept }, maxPending }) };
}

test('the verifier reserves capacity through the replay decision and final reply', async () => {
  const { posts, open } = harness();
  const entries = [];
  const verifier = await open(1, (entry) => entries.push(entry) === 1);
  const answer = verifier.verify({ carrier: 'request' }, 'presentation');
  const busy = verifier.statusDigest('list');
  assert.equal(posts.length, 1);
  await assert.rejects(busy, { code: 'Busy' });
  await posts[0].send({ question: 'entry' });
  assert.deepEqual(entries, ['entry']);
  assert.equal(posts[1].answer, true);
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
