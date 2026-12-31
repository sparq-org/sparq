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
  assert.equal(shown[0].holderBinding, false);
  assert.match(shown[0].query, /ASK/i);
  assert.deepEqual(shown[0].issuers.map(entry => entry.issuer), ['urn:authority:1']);
  assert.equal(shown[0].answer, true);
  assert.deepEqual(result, { answer: true, acceptedChallenges: 1 });
});

test('holder-bound loopback SELECT verifies the two previewed RDF terms', async () => {
  const shown = [];
  const result = await exchange(process.env.SPARQ_PQ_CROSS, preview => {
    shown.push(preview);
    return preview.holderBinding && Boolean(preview.select);
  }, 'bound-select');
  assert.equal(shown.length, 1);
  assert.equal(shown[0].holderBinding, true);
  assert.match(shown[0].query, /SELECT \?v/);
  assert.deepEqual(shown[0].issuers.map(entry => entry.issuer), ['urn:authority:1']);
  assert.equal(result.acceptedChallenges, 1);
  assert.deepEqual(result.select, shown[0].select);
  assert.deepEqual(result.select.head, { vars: ['v'] });
  // UNION has no ordering guarantee. Compare the full multiset of bindings.
  const rows = result.select.results.bindings.toSorted((a, b) =>
    a.v.datatype.localeCompare(b.v.datatype));
  const xsd = 'http://www.w3.org/2001/XMLSchema#';
  assert.deepEqual(rows, [
    { v: { type: 'literal', datatype: xsd + 'date', value: '2009-05-23' } },
    { v: { type: 'literal', datatype: xsd + 'integer', value: '5' } },
  ]);
});
