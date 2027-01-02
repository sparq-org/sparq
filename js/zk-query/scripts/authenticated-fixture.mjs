// Research grade and not externally audited. Maintainer-only: writes the real
// proof that the unit tests read, after the catalogue or the request changes.
import assert from 'node:assert/strict';
import { writeFileSync } from 'node:fs';
import { testIssuerKeygen, request, prove, verify } from '../index.js';
import { canonicalGraph, issueFixture, trustMembers } from './test-credentials.mjs';
const issuer = testIssuerKeygen('00'.repeat(32));
const credentials = [issueFixture(issuer, canonicalGraph(''), '01'.repeat(32))];
const policy = {
  bounds: { credentials: 1, quadsPerCredential: 3, rowsPerTable: 1 },
  trustedIssuers: [issuer.publicKey], trustMembers: trustMembers(issuer),
  audience: 'urn:sparq:test:verifier', notBefore: 0, notAfter: 32503680000,
};
const stored = request({ query: 'ASK {}', policy, nonce: '07'.repeat(32) });
const { presentation, result } = await prove({ request: stored, credentials, backend: { type: 'native', presentationSaltHex: '03'.repeat(32) } });
const accepted = await verify({ request: stored, presentation, seenNonces: new Set() });
assert.equal(accepted.verified, true, accepted.reason);
writeFileSync(new URL('../test/fixtures/authenticated.json', import.meta.url), JSON.stringify({ request: stored, presentation, result, accepted }, null, 2) + '\n');
