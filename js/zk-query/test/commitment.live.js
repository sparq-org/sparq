// Research grade and not externally audited. Synthetic public test keys only.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { prove, request, testIssuerKeygen, verify } from '../index.js';
import { canonicalGraph, issueFixture, trustMembers } from '../scripts/test-credentials.mjs';

test('the Poseidon2 commitment selects its own plan and binds the presented data', async () => {
  const issuer = testIssuerKeygen('00'.repeat(32));
  const graph = '<urn:a> <urn:p> <urn:x> .\n<urn:b> <urn:p> <urn:y> .\n';
  const credential = issueFixture(issuer, canonicalGraph(graph), '01'.repeat(32));
  const ask = (commitmentHash, nonce) => request({
    query: 'SELECT ?s ?x WHERE {?s <urn:p> ?x}', nonce,
    policy: {
      bounds: { credentials: 1, quadsPerCredential: 5, rowsPerTable: 4 },
      trustedIssuers: [issuer.publicKey], trustMembers: trustMembers(issuer),
      audience: 'urn:sparq:test:commitment', commitmentHash,
    },
  });
  const stored = ask('poseidon2', '0c'.repeat(32)), sha = ask('sha256', '0d'.repeat(32));
  assert.notEqual(stored.planHash, sha.planHash);
  assert.equal(sha.policy.commitmentHash, undefined);
  assert.match(stored.requestRdf, /commitmentHash/);
  assert.doesNotMatch(sha.requestRdf, /commitmentHash/);
  const presentationSaltHex = '05'.repeat(32);
  const present = request => prove({ request, credentials: [credential], backend: { type: 'wasm', presentationSaltHex } });
  const { presentation, result } = await present(stored);
  assert.equal(result.rows.length, 2);
  const other = await present(sha);
  assert.deepEqual(other.result, result);
  assert.notEqual(other.presentation.inputCommitment, presentation.inputCommitment);
  const seenNonces = new Set();
  const check = (request, presentation) => verify({ request, presentation, seenNonces });
  for (const [request, changed] of [
    [stored, { ...presentation, inputCommitment: other.presentation.inputCommitment }],
    [stored, { ...presentation, inputCommitment: '00'.repeat(32) }],
    [stored, { ...presentation, proof: other.presentation.proof }],
    [sha, { ...presentation, requestDigest: sha.digest }],
  ]) assert.equal((await check(request, changed)).verified, false);
  assert.equal(seenNonces.size, 0);
  for (const [request, honest] of [[stored, presentation], [sha, other.presentation]]) {
    const accepted = await check(request, honest);
    assert.equal(accepted.verified, true, accepted.reason);
    assert.deepEqual(accepted.released, result);
  }
  assert.equal(seenNonces.size, 2);
});
