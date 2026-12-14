// Research grade and externally unaudited. Synthetic credentials only.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { issue, issuerKeygen, prove, request, testIssue, testIssuerKeygen, verify } from '../index.js';
import { trustMembers } from '../scripts/test-credentials.mjs';

const SUITE = 'schnorr-poseidon2-merkle-pos-2026';
const config = suite => ({
  proofConfigNQuads: `_:proof <https://w3id.org/security#cryptosuite> "${suite}" .\n`
    + '_:proof <https://w3id.org/security#verificationMethod> <urn:method> .\n',
});
// The indexed member signs a verifiable credential: a typed root with one
// issuer IRI and one credential subject, then the claims.
const indexedGraph = claims =>
  '<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n'
  + '<urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .\n'
  + '<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject> <urn:subject> .\n' + claims;
const ONE = '<urn:a> <urn:p> <urn:x> .\n';
const TWO = ONE + '<urn:b> <urn:p> <urn:y> .\n';
const bounds = { credentials: 1, quadsPerCredential: 8, rowsPerTable: 2 };

for (const openingProfile of ['indexed-presence', 'indexed']) {
  test(`${openingProfile} proves and verifies a signed ASK through the Node API`, async () => {
    // Ordinary issuance on one profile and seeded issuance on the other, so
    // both entry points reach the indexed member.
    const seeded = openingProfile === 'indexed';
    const issuer = seeded ? testIssuerKeygen('07'.repeat(32)) : issuerKeygen();
    const issued = (graphNQuads, seedHex, suite = SUITE) => seeded
      ? testIssue({ issuer, graphNQuads, status: config(suite), seedHex })
      : issue({ issuer, graphNQuads, status: config(suite) });
    const stored = request({
      query: 'ASK {?s <urn:p> ?o}',
      nonce: (seeded ? '32' : '31').repeat(32),
      policy: {
        bounds, openingProfile, openedRun: 1,
        trustedIssuers: [issuer.publicKey], trustMembers: trustMembers(issuer),
        audience: 'urn:sparq:test:indexed',
      },
    });
    const credential = issued(indexedGraph(ONE), '08'.repeat(32));
    const { presentation } = await prove({ request: stored, credentials: [credential] });
    const accepted = await verify({ request: stored, presentation, seenNonces: new Set() });
    assert.equal(accepted.verified, true, accepted.reason);
    assert.deepEqual(accepted.released, { boolean: true });

    // A credential of the ordinary member does not satisfy an indexed request.
    const other = issued(indexedGraph(ONE), '0a'.repeat(32), 'schnorr-poseidon2-merkle-2026');
    await assert.rejects(prove({ request: stored, credentials: [other] }));

    const two = issued(indexedGraph(TWO), '09'.repeat(32));
    if (seeded) {
      // A range opening counts the whole selected run before any slice, so
      // two matching quads exceed the opened run of one.
      const diagnostics = [];
      await assert.rejects(prove({
        request: stored,
        credentials: [two],
        onCapacityDiagnostic: reason => diagnostics.push(reason),
      }), { message: 'capacity refusal' });
      assert.deepEqual(diagnostics, ['opened run']);
    } else {
      // A presence opening of one scan selects the first qualifying quad of
      // each credential in primary-tree order, and the opened run of one
      // applies to that selection, so the same two matching quads prove.
      const { presentation: selected } = await prove({ request: stored, credentials: [two] });
      const checked = await verify({ request: stored, presentation: selected, seenNonces: new Set() });
      assert.equal(checked.verified, true, checked.reason);
      assert.deepEqual(checked.released, { boolean: true });
    }
  });
}
