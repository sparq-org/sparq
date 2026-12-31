import assert from 'node:assert/strict';
import test from 'node:test';
import { exchange } from './local.mjs';

test('loopback ASK proof credits the original verifier session', async () => {
  const shown = [];
  const result = await exchange(process.env.SPARQ_PQ_CROSS, preview => {
    shown.push(preview);
    return preview.answer === true;
  });
  assert.equal(shown.length, 1);
  assert.match(shown[0].query, /ASK/i);
  assert.deepEqual(shown[0].issuers.map(entry => entry.issuer), ['urn:authority:1']);
  assert.equal(shown[0].answer, true);
  assert.deepEqual(result, { answer: true, acceptedChallenges: 1 });
});
