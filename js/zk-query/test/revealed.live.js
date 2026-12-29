// Research grade and not externally audited. Synthetic public test keys only.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { prove, request, testIssuerKeygen, verify } from '../index.js';
import { canonicalGraph, issueFixture, trustMembers } from '../scripts/test-credentials.mjs';

test('revealed signature mode proves and verifies through the Node API', async () => {
  const issuer = testIssuerKeygen('00'.repeat(32));
  const credential = issueFixture(issuer, canonicalGraph(''), '01'.repeat(32));
  const other = issueFixture(issuer, canonicalGraph(''), '02'.repeat(32));
  const stored = request({
    query: 'ASK {}',
    nonce: '0a'.repeat(32),
    policy: {
      bounds: { credentials: 1, quadsPerCredential: 3, rowsPerTable: 1 },
      trustedIssuers: [issuer.publicKey], trustMembers: trustMembers(issuer),
      audience: 'urn:sparq:test:verifier', signatureMode: 'revealed',
    },
  });
  const { presentation } = await prove({
    request: stored, credentials: [credential], backend: 'wasm',
  });
  assert.equal(presentation.signatureMode, 0);
  assert.equal(presentation.revealedSignatures.length, 1);
  const [disclosure] = presentation.revealedSignatures;
  assert.equal(disclosure.securingMechanism, 'https://w3id.org/sparq/vcq#MerkleRoot');
  assert.equal(disclosure.cryptosuite, 'schnorr-poseidon2-merkle-2026');
  assert.equal(disclosure.verificationMethod, trustMembers(issuer)[0].verificationMethod);
  assert.equal(disclosure.issuer, undefined);
  assert.equal(disclosure.publicKey, issuer.publicKey);
  assert.equal(disclosure.signatureHex, credential.signatureHex);
  assert.match(disclosure.message, /^[0-9a-f]{64}$/);
  const bad = structuredClone(presentation);
  bad.revealedSignatures[0].signatureHex = other.signatureHex;
  const seenNonces = new Set();
  const refused = await verify({ request: stored, presentation: bad, seenNonces });
  assert.equal(refused.verified, false);
  assert.match(refused.reason, /revealed credential signature/);
  assert.equal(seenNonces.size, 0);
  for (const [field, value, reason] of [
    ['verificationMethod', 'urn:method:other', /verification method is untrusted/],
    ['issuer', 'urn:issuer', /revealed record issuer/],
    ['cryptosuite', 'ecdsa-rdfc-2019', /revealed record suite/],
  ]) {
    const changed = structuredClone(presentation);
    changed.revealedSignatures[0][field] = value;
    const result = await verify({ request: stored, presentation: changed, seenNonces });
    assert.equal(result.verified, false);
    assert.match(result.reason, reason);
  }
  assert.equal(seenNonces.size, 0);
  const wrongMode = await verify({
    request: stored, presentation: { ...presentation, signatureMode: 1 }, seenNonces,
  });
  assert.equal(wrongMode.verified, false);
  assert.match(wrongMode.reason, /signature mode mismatch: expected revealed \(0\), received hidden \(1\)/);
  assert.equal(seenNonces.size, 0);
  const accepted = await verify({ request: stored, presentation, seenNonces });
  assert.equal(accepted.verified, true, accepted.reason);
  assert.deepEqual(accepted.released, { boolean: true });
  assert.deepEqual([...seenNonces], [stored.nonce]);
});
