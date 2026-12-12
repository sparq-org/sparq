// Research grade and not externally audited. Synthetic credentials only.
import { test } from 'node:test';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { abi } from '@noir-lang/noir_js';
import { createBackend, verifyProofSync } from '../internal/runtime.mjs';
import { prove as proveCircuit } from '../wasm-prover.mjs';
import assert from 'node:assert/strict';
import { prove, request, testIssuerKeygen, verify } from '../index.js';
import { canonicalGraph, issueFixture, trustMembers } from '../scripts/test-credentials.mjs';

test('verification replays the released expressions, order and uniqueness before consumption', async () => {
  const issuer = testIssuerKeygen('00'.repeat(32));
  const graph = [17, 19].map(age =>
    `<urn:s${age}> <urn:age> "${age}"^^<http://www.w3.org/2001/XMLSchema#integer> .\n`).join('');
  const credential = issueFixture(issuer, canonicalGraph(graph), '01'.repeat(32));
  const stored = request({
    query: 'SELECT DISTINCT ?age (?age >= 18 AS ?adult) (?age AS ?copy) (2 > 1 AS ?yes) WHERE { ?s <urn:age> ?age FILTER(1 < 2) } ORDER BY DESC(?age)',
    nonce: '09'.repeat(32),
    policy: {
      bounds: { credentials: 1, quadsPerCredential: 4, rowsPerTable: 4 },
      trustedIssuers: [issuer.publicKey], trustMembers: trustMembers(issuer),
      audience: 'urn:sparq:test:disclosure',
    },
  });
  const { presentation } = await prove({ request: stored, credentials: [credential], backend: 'wasm' });
  const seenNonces = new Set();
  const check = presentation => verify({ request: stored, presentation, seenNonces });
  const { rows } = presentation.result;
  assert.equal(rows.length, 2);
  assert.match(rows[0][0], /^"19"/);
  assert.match(rows[0][1], /^"true"/);
  assert.match(rows[1][1], /^"false"/);
  assert.equal(rows[0][0], rows[0][2]);
  assert.equal(rows[1][3], rows[0][1]);
  for (const [edit, expected] of [
    [r => { r[0][1] = r[1][1]; }, /released expression/],
    [r => { r[0][2] = r[1][2]; }, /released expression/],
    [r => { r[0][3] = r[1][1]; }, /released expression/],
    [r => r.reverse(), /result order/],
    [r => r.push(r[1]), /duplicate released binding/],
  ]) {
    const changed = structuredClone(presentation);
    edit(changed.result.rows);
    const refused = await check(changed);
    assert.equal(refused.verified, false);
    assert.match(refused.reason, expected);
    assert.equal(seenNonces.size, 0);
  }
  const duplicate = await repeatedBindings(stored, credential);
  const refused = await check(duplicate);
  assert.equal(refused.verified, false);
  assert.match(refused.reason, /duplicate released binding/);
  assert.equal(seenNonces.size, 0);
  const accepted = await check(presentation);
  assert.equal(accepted.verified, true, accepted.reason);
  assert.deepEqual(accepted.released, presentation.result);
  assert.deepEqual([...seenNonces], [stored.nonce]);
});

// Exercise the exact boundary. Both set inclusions hold if every binding
// occurs twice. Rebind the public table and verify that raw proof separately.
async function repeatedBindings(stored, credential) {
  const host = createRequire(import.meta.url)('../wasm/sparq_zk_query_wasm.cjs');
  const fixture = JSON.parse(host.hostCall('prepareProof', JSON.stringify({
    request: stored, credentials: [credential], clock: stored.policy.notBefore,
  })));
  const assets = new URL('../assets/', import.meta.url);
  const read = name => JSON.parse(readFileSync(new URL(name, assets)));
  const program = read(`${stored.planHash}.json`);
  const inputs = fixture.witnessInputs.json;
  const words = () => {
    const witness = abi.abiEncode(program.abi, inputs);
    return fixture.publicInputs.map((_, i) => witness.get(i));
  };
  assert.deepEqual(words().map(BigInt), fixture.publicInputs.map(BigInt));
  const twice = ([a, b]) => [a, a, b, b];
  for (const table of [inputs.t3, inputs.result]) {
    table.rows = twice(table.rows);
    table.len = '4';
  }
  const publicInputs = words();
  const crsDirectory = new URL('crs/', assets), crsPins = read('crs.pins.json');
  const expectedKey = Buffer.from(stored.verificationKey, 'hex');
  const api = await createBackend(crsDirectory, crsPins, 'verify');
  try {
    const field = x => Buffer.from(BigInt(x).toString(16).padStart(64, '0'), 'hex');
    let state = field(0x4e5153544d5431n);
    for (const word of publicInputs.slice(0, -1)) {
      state = api.poseidon2Hash({ inputs: [state, field(word)] }).hash;
    }
    inputs.statement_binding = '0x' + Buffer.from(state).toString('hex');
    publicInputs[publicInputs.length - 1] = inputs.statement_binding;
  } finally { api.destroy(); }
  const raw = await proveCircuit({ program }, { json: inputs }, {
    expectedKey, publicInputs, crsDirectory, crsPins,
  });
  const verifier = await createBackend(crsDirectory, crsPins, 'verify');
  try { assert.equal(verifyProofSync(verifier, { ...raw, verificationKey: expectedKey }), true); }
  finally { verifier.destroy(); }
  const presentation = fixture.presentationSkeleton;
  presentation.result.rows = twice(presentation.result.rows);
  presentation.proof = Buffer.from(raw.proof).toString('hex');
  return presentation;
}

test('operator release checks language-tagged order and bound false', () => {
  const host = createRequire(import.meta.url)('../wasm/sparq_zk_query_wasm.cjs');
  const query = "SELECT ?k (?k = 'a'@en AS ?same) WHERE { VALUES ?k { 'a'@en 'b'@en } } ORDER BY DESC(?k)";
  const check = rows => JSON.parse(host.hostCall('testOperatorFixture', JSON.stringify({
    query, released: { variables: ['k', 'same'], rows },
  })));
  const bool = value => `"${value}"^^<http://www.w3.org/2001/XMLSchema#boolean>`;
  const a = ['"a"@en', bool(true)], b = ['"b"@en', bool(false)];
  assert.ok(check([b, a]).publicInputs.length);
  assert.throws(() => check([a, b]), /result order/);
  assert.throws(() => check([[b[0], null], a]), /released expression/);
});
