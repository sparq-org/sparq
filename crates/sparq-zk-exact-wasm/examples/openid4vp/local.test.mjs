import assert from 'node:assert/strict';
import test from 'node:test';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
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

test('one loopback presentation carries amounts from two selected licences', async () => {
  const shown = [];
  const result = await exchange(process.env.SPARQ_PQ_CROSS, preview => {
    shown.push(preview);
    return preview.credentialCount === 2 && Boolean(preview.select);
  }, 'pair-select');
  assert.equal(shown.length, 1);
  assert.equal(shown[0].credentialCount, 2);
  assert.equal(shown[0].holderBinding, false);
  assert.deepEqual(shown[0].issuers.map(entry => entry.issuer), ['urn:authority:pair']);
  assert.equal(result.acceptedChallenges, 1);
  assert.deepEqual(result.select, shown[0].select);
  assert.deepEqual(result.select.head, { vars: ['amount'] });
  const rows = result.select.results.bindings.toSorted((a, b) =>
    a.amount.value.localeCompare(b.amount.value));
  assert.deepEqual(rows, ['5', '7'].map(value => ({
    amount: { type: 'literal', datatype: 'http://www.w3.org/2001/XMLSchema#integer', value },
  })));
});

test('wildcard SELECT needs more than eight rows on the checked fixture', async () => {
  const dir = process.env.SPARQ_PQ_CROSS;
  const { default: api } = await import(pathToFileURL(resolve(dir, 'pkg/sparq_zk_exact_wasm.js')));
  const [, checked] = JSON.parse(await readFile(resolve(dir, 'cases.json'), 'utf8'));
  const { template, status: { url, purposes, list, bits } } = checked;
  assert.equal(template.maxResults, 1);
  template.checks.status.accepted = [
    api.statusSnapshotDigest(url, purposes, new Uint8Array(list), bits),
  ];
  template.query = 'SELECT ?p WHERE { ?s ?p ?v }';
  template.maxResults = 8;
  const plan = JSON.parse(api.explainTemplate(JSON.stringify(template)));
  assert.equal(plan.firstFailure, null);
  assert.equal(plan.resultRows, 8);
  // This fixture has one canonical triple per line. Projection preserves
  // occurrences, including repeated predicates. No presentation is requested.
  const triples = JSON.parse(checked.credential).document.trim().split('\n');
  assert.equal(new Set(triples).size, 15);
  assert.ok(new Set(triples).size > plan.resultRows);
});
