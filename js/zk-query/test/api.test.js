// Research grade and not externally audited. Synthetic public test keys only.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, mkdtempSync, writeFileSync, existsSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { createRequire } from 'node:module';
import { issuerKeygen, testIssuerKeygen, issue, testIssue, request, prove, verify } from '../index.js';
import { canonicalGraph, issueFixture, proofConfiguration, trustMembers } from '../scripts/test-credentials.mjs';
const fixture = JSON.parse(readFileSync(new URL('./fixtures/authenticated.json', import.meta.url)));
const vector = JSON.parse(readFileSync(new URL('./fixtures/issuance.json', import.meta.url)));
const clone = x => structuredClone(x);
const refused = answer => { assert.equal(answer.verified, false); assert.ok(answer.reason); assert.equal('report' in answer, false); };

test('suite deterministic issuance matches the native reference byte for byte', () => {
  const issuer = testIssuerKeygen(vector.issuerSeedHex);
  assert.equal(issuer.publicKey, vector.expected.publicKey);
  const input = { issuer, graphNQuads: vector.graphNQuads, status: { proofConfigNQuads: vector.proofConfigNQuads }, seedHex: vector.seedHex };
  const { publicKey, ...expected } = vector.expected;
  assert.deepEqual(testIssue(input), { ...expected, issuer: publicKey });
  assert.deepEqual(testIssue(input), testIssue(input));
});
test('production issuance draws fresh randomness and test issuance refuses production keys', () => {
  const issuer = issuerKeygen(), other = issuerKeygen();
  assert.notEqual(issuer.secretKeyHex, other.secretKeyHex);
  assert.throws(() => issuerKeygen(vector.issuerSeedHex), /seed/);
  const input = { issuer, graphNQuads: vector.graphNQuads, status: proofConfiguration('urn:method') };
  assert.notEqual(issue(input).saltHex, issue(input).saltHex);
  assert.throws(() => testIssue({ ...input, seedHex: vector.seedHex }), /test issuer/);
  assert.throws(() => issue({ ...input, seedHex: vector.seedHex }), /seed/);
});
test('issuance requires the complete proof configuration', () => {
  const issuer = testIssuerKeygen(vector.issuerSeedHex);
  const issueWith = status => testIssue({ issuer, graphNQuads: vector.graphNQuads, seedHex: vector.seedHex, status });
  assert.throws(() => issueWith(undefined), /proof configuration/);
  const { proofConfigNQuads } = proofConfiguration('urn:method', '2026-11-13T00:00:00Z');
  assert.match(issueWith({ proofConfigNQuads }).proofConfigNQuads, /assertionMethod/);
  for (const [from, to] of [
    ['#assertionMethod>', '#authentication>'],
    ['00:00:00Z', '00:00:00'],
    ['^^<https://w3id.org/security#cryptosuiteString>', ''],
    ['_:proof <https://w3id.org/security#verificationMethod> <urn:method> .\n', ''],
    [/$/, '_:proof <https://w3id.org/security#expiration> "2030-01-01T00:00:00Z"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n'],
  ]) {
    const changed = proofConfigNQuads.replace(from, to);
    assert.notEqual(changed, proofConfigNQuads);
    assert.throws(() => issueWith({ proofConfigNQuads: changed }), /configuration/);
  }
});
test('the complete configuration selects indexed issuance for both issuer APIs', () => {
  const graphNQuads = canonicalGraph('<urn:a> <urn:p> <urn:b> .\n');
  const suite = 'schnorr-poseidon2-merkle-pos-2026';
  const status = proofConfiguration('urn:method', '2026-11-13T00:00:00Z', suite);
  const seeded = { issuer: testIssuerKeygen(vector.issuerSeedHex), seedHex: vector.seedHex };
  const production = { issuer: issuerKeygen() };
  for (const [sign, input] of [[issue, production], [testIssue, seeded]]) {
    const signed = sign({ ...input, graphNQuads, status });
    assert.ok(signed.proofConfigNQuads.includes(suite));
    assert.throws(() => sign({ ...input, graphNQuads }), /proof configuration/);
    const short = { proofConfigNQuads: status.proofConfigNQuads.split('\n').filter(line => line.includes('#cryptosuite>')).join('') + '\n' };
    assert.throws(() => sign({ ...input, graphNQuads, status: short }), /configuration/);
  }
});
test('stored request derives its plan and refuses uncatalogued plans and unsupported policies', () => {
  const r = fixture.request;
  assert.deepEqual(request({ query: r.query, policy: r.policy, nonce: r.nonce }), r);
  assert.throws(() => request({ query: 'SELECT ?s WHERE { ?s <urn:uncatalogued> ?o }', policy: r.policy, nonce: r.nonce }), /missing catalogue plan/);
  // Envelope policy selects a different program; an uncatalogued combination refuses.
  assert.throws(() => request({ query: r.query, policy: { ...r.policy, holderBinding: {} }, nonce: r.nonce }), /missing catalogue plan/);
});
test('signature mode is bound to the stored request and shares the catalogue plan', () => {
  const { query, policy, nonce } = fixture.request;
  const withMode = signatureMode => request({ query, policy: { ...policy, signatureMode }, nonce });
  assert.deepEqual(withMode('hidden'), fixture.request);
  const revealed = withMode('revealed');
  assert.equal(revealed.policy.signatureMode, 'revealed');
  assert.equal(revealed.planHash, fixture.request.planHash);
  assert.equal(revealed.verificationKey, fixture.request.verificationKey);
  assert.notEqual(revealed.digest, fixture.request.digest);
  assert.match(revealed.requestRdf, /signatureMode/);
  assert.throws(() => withMode('other'), /unknown variant/);
  const host = createRequire(import.meta.url)('../wasm/sparq_zk_query_wasm.cjs');
  const presentation = { ...fixture.presentation, requestDigest: revealed.digest, signatureMode: 0 };
  const malformed = {
    securingMechanism: '', cryptosuite: '', verificationMethod: '', message: '', publicKey: '', signatureHex: '',
  };
  const statement = (signatureMode, revealedSignatures) => host.hostCall('statement', JSON.stringify({
    request: revealed, presentation: { ...presentation, signatureMode, revealedSignatures },
  }));
  assert.throws(() => statement(0, [malformed, malformed]), /revealed credential count/);
  assert.throws(() => statement(1, [malformed]), /signature mode mismatch: expected revealed \(0\), received hidden \(1\)/);
});
test('holder refuses a key mismatch before decoding credentials', async () => {
  const r = clone(fixture.request); r.verificationKey = '00';
  await assert.rejects(prove({ request: r, credentials: null }), /request reconstruction|key mismatch/);
});
test('canonical authorization refuses missing members and inconsistent trusted keys', () => {
  const r = fixture.request;
  const policy = clone(r.policy); delete policy.trustMembers;
  assert.throws(() => request({ query: r.query, policy, nonce: r.nonce }), /canonical trust members required/);
  policy.trustMembers = trustMembers(testIssuerKeygen('02'.repeat(32)));
  assert.throws(() => request({ query: r.query, policy, nonce: r.nonce }), /trust member keys differ/);
});
test('canonical witness refuses an unauthorized issuer or verification method', () => {
  const issuer = testIssuerKeygen('00'.repeat(32));
  const credential = issueFixture(issuer, canonicalGraph(''), '01'.repeat(32));
  const host = createRequire(import.meta.url)('../wasm/sparq_zk_query_wasm.cjs');
  for (const field of ['issuer', 'verificationMethod']) {
    const r = fixture.request, policy = clone(r.policy);
    policy.trustMembers[0][field] = 'urn:unauthorized';
    const stored = request({ query: r.query, policy, nonce: r.nonce });
    assert.throws(() => host.hostCall('prepareProof', JSON.stringify({ request: stored, credentials: [credential], clock: r.policy.notBefore })), /issuer authorization set/);
  }
  const misplaced = canonicalGraph('').replace('<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject>', '<urn:other> <https://www.w3.org/2018/credentials#credentialSubject>');
  const wrongRoot = issueFixture(issuer, misplaced, '02'.repeat(32));
  assert.throws(() => host.hostCall('prepareProof', JSON.stringify({ request: fixture.request, credentials: [wrongRoot], clock: fixture.request.policy.notBefore })), /credentialSubject absent on credential root/);
  const graphOnly = issueFixture(issuer, '<urn:a> <urn:p> <urn:b> .', '01'.repeat(32));
  assert.throws(() => host.hostCall('prepareProof', JSON.stringify({ request: fixture.request, credentials: [graphOnly], clock: fixture.request.policy.notBefore })), /credential root cardinality/);
});
test('holder refuses missing native binaries with the expected version and digest', async () => {
  await assert.rejects(prove({ request: fixture.request, credentials: null, backend: { type: 'native', nargoPath: '/missing-sparq-binary' } }), /missing.*nargo expected.*SHA-256/);
});
test('binary digest is checked before any child executes', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'sparq-query-pin-test-'));
  const binary = join(directory, 'counterfeit'), marker = join(directory, 'executed');
  try {
    writeFileSync(binary, `#!/bin/sh\ntouch '${marker}'\necho counterfeit\n`, { mode: 0o700 });
    await assert.rejects(prove({ request: fixture.request, credentials: null, backend: { type: 'native', nargoPath: binary } }), /binary pin mismatch.*nargo expected.*SHA-256/);
    assert.equal(existsSync(marker), false);
  } finally { rmSync(directory, { recursive: true, force: true }); }
});
test('native authenticated proof verifies in Node and reports only the bound guarantees', async () => {
  const seen = new Set();
  const answer = await verify({ ...fixture, seenNonces: seen });
  assert.equal(answer.verified, true, answer.reason);
  assert.deepEqual(answer.released, fixture.result);
  assert.deepEqual(answer.report.rule, { query: fixture.request.query, planHash: fixture.request.planHash });
  assert.deepEqual(answer.report.issuers, fixture.request.policy.trustedIssuers);
  assert.deepEqual(answer.report.trustMembers, fixture.request.policy.trustMembers);
  assert.deepEqual(answer.report.subject, []);
  assert.equal(answer.report.complete, true);
  assert.equal(answer.report.fresh, fixture.request.nonce);
  assert.deepEqual([...seen], [fixture.request.nonce]);
});
test('replayed challenge is refused without a report', async () => {
  refused(await verify({ ...fixture, seenNonces: new Set([fixture.request.nonce]) }));
});
test('wrong verifier request is refused before consuming its challenge', async () => {
  const r = fixture.request;
  const wrong = request({ query: r.query, policy: r.policy, nonce: '08'.repeat(32) });
  const seen = new Set(); refused(await verify({ request: wrong, presentation: fixture.presentation, seenNonces: seen }));
  assert.equal(seen.size, 0);
});
test('altered released result reaches proof rejection without consuming the challenge', async () => {
  const presentation = clone(fixture.presentation); presentation.result.boolean = !presentation.result.boolean;
  const seen = new Set(); const answer = await verify({ request: fixture.request, presentation, seenNonces: seen });
  refused(answer); assert.match(answer.reason, /proof rejected/); assert.equal(seen.size, 0);
});
test('missing nonce store fails closed', async () => { const answer = await verify(fixture); refused(answer); assert.match(answer.reason, /nonce store is required/); });
test('nonce-store infrastructure errors fail closed', async () => {
  refused(await verify({ ...fixture, seenNonces: { consume() { throw new Error('store offline'); } } }));
});
test('invalid proof cannot consume a nonce even when the store would fail', async () => {
  let calls = 0; const presentation = clone(fixture.presentation); presentation.proof = '00';
  refused(await verify({ request: fixture.request, presentation, seenNonces: { consume() { calls++; throw new Error('must not run'); } } }));
  assert.equal(calls, 0);
});

test('agreed commitments use the supplied presentation salt and reject a different salt', () => {
  const host = createRequire(import.meta.url)('../wasm/sparq_zk_query_wasm.cjs');
  const issuer = testIssuerKeygen('00'.repeat(32));
  const credentials = [issueFixture(issuer, canonicalGraph(''), '01'.repeat(32))];
  const salt = '03'.repeat(32);
  const prepare = (stored, presentationSaltHex) => JSON.parse(host.hostCall('prepareProof', JSON.stringify({ request: stored, credentials, clock: 1, presentationSaltHex })));
  const prepared = prepare(fixture.request, salt);
  const r = fixture.request;
  const anchored = request({ query: r.query, policy: { ...r.policy, inputCommitment: prepared.presentationSkeleton.inputCommitment }, nonce: r.nonce });
  assert.equal(prepare(anchored, salt).presentationSkeleton.inputCommitment, anchored.policy.inputCommitment);
  assert.throws(() => prepare(anchored, '04'.repeat(32)), /dataset commitment agreement/);
});

test('holder preparation accepts a varied claim and refuses a fresh-salt reissue in both signature modes', () => {
  const host = createRequire(import.meta.url)('../wasm/sparq_zk_query_wasm.cjs');
  const cases = JSON.parse(readFileSync(new URL('./fixtures/n0.json', import.meta.url)));
  const { query, bounds, sources } = cases.find(sample => sample.name === 'join-two-credentials');
  const issuer = testIssuerKeygen('00'.repeat(32));
  const policy = {
    bounds, trustedIssuers: [issuer.publicKey], trustMembers: trustMembers(issuer),
    audience: 'urn:sparq:test:verifier', notBefore: 0, notAfter: 32503680000,
  };
  const first = issueFixture(issuer, sources[0], '01'.repeat(32));
  // Same issuer and document, fresh tree salt: one credential.
  const reissued = issueFixture(issuer, sources[0], '02'.repeat(32));
  assert.notEqual(first.saltHex, reissued.saltHex);
  // Same issuer, one claim changed: a different credential.
  const claim = '<urn:b> <urn:p> "2"^^<http://www.w3.org/2001/XMLSchema#integer> .';
  assert.ok(sources[0].includes(claim));
  const varied = issueFixture(issuer, sources[0].replace(claim, claim.replace('"2"', '"3"')), '02'.repeat(32));
  for (const signatureMode of ['hidden', 'revealed']) {
    const stored = request({ query, policy: { ...policy, signatureMode }, nonce: '09'.repeat(32) });
    const prepare = other => host.hostCall('prepareProof', JSON.stringify({
      request: stored, credentials: [first, other], clock: 1, presentationSaltHex: '03'.repeat(32),
    }));
    assert.ok(JSON.parse(prepare(varied)).presentationSkeleton.inputCommitment);
    for (const duplicate of [clone(first), reissued]) {
      assert.throws(() => prepare(duplicate), /CREDENTIAL_NOT_ADMITTED_ERROR: duplicate credential content/);
    }
  }
});
