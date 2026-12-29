// Research grade and not externally audited.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { cpSync, symlinkSync, mkdtempSync, readFileSync, writeFileSync, rmSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { createRequire } from 'node:module';
import { prove, request, testIssuerKeygen } from '../index.js';
import { sha256 } from '../internal/runtime.mjs';
import { catalogueBuildDigest } from '../scripts/cache.mjs';
import { canonicalGraph, issueFixture } from '../scripts/test-credentials.mjs';
import { consumerCases } from '../scripts/consumer-cases.mjs';
import { examplePolicy } from '../scripts/catalogue-example.mjs';
import { wasmProverFits, keyDyadicSize } from '../wasm-prover.mjs';
const host = createRequire(import.meta.url)('../wasm/sparq_zk_query_wasm.cjs');
test('every catalogue example derives its pinned plan and leaves no stale assets', () => {
  const directory = new URL('../assets/', import.meta.url);
  const table = JSON.parse(readFileSync(new URL('catalogue.json', directory)));
  const toolchainDigest = sha256(readFileSync(new URL('toolchain.pins.json', directory)));
  const issuer = testIssuerKeygen('00'.repeat(32));
  const basicCases = JSON.parse(readFileSync(new URL('./fixtures/n0.json', import.meta.url)));
  const wasmExamples = new Set(['authenticated-smoke', ...basicCases.map(sample => sample.name)]);
  for (const entry of table.entries) {
    const query = entry.example.query;
    const policy = examplePolicy(entry.example, issuer, 'urn:sparq:test:catalogue');
    const stored = request({ query, policy, nonce: '09'.repeat(32) });
    assert.equal(stored.planHash, entry.planHash);
    assert.equal(stored.verificationKey, readFileSync(new URL(entry.vk, directory), 'utf8').trim());
    const plan = JSON.parse(host.hostCall('plan', JSON.stringify({ query, policy })));
    assert.equal(catalogueBuildDigest(plan.files, table.sourceBundleSha256, toolchainDigest), entry.buildInputSha256, `stale build inputs for ${entry.example.name}`);
    if (wasmExamples.has(entry.example.name)) assert.equal(entry.wasmProving, true, `WebAssembly proving disabled for ${entry.example.name}`);
    if (entry.wasmProving) assert(wasmProverFits(keyDyadicSize(Buffer.from(stored.verificationKey, 'hex'))), `${entry.planHash} admits WebAssembly beyond its bound`);
  }
  for (const sample of basicCases) {
    const entry = table.entries.find(entry => entry.planHash === sample.planHash);
    assert.equal(entry?.packageName, sample.packageName, `stale plan hash in fixtures/n0.json for ${sample.name}`);
  }
  const keys = readdirSync(directory).filter(name => /^[a-f0-9]{64}\.vk\.hex$/.test(name));
  assert.deepEqual(keys.sort(), table.entries.map(entry => entry.vk).sort());
  for (const name of readdirSync(directory).filter(name => /^[a-f0-9]{64}\.json$/.test(name))) assert(table.entries.some(entry => entry.acir === name), 'stale catalogue program');
});
test('both indexed profiles resolve a pinned catalogue plan and refuse the rest', () => {
  const issuer = testIssuerKeygen('00'.repeat(32));
  const policy = examplePolicy({
    bounds: { credentials: 1, quadsPerCredential: 8, rowsPerTable: 2 },
    envelope: { openingProfile: 'indexed', openedRun: 1 },
  }, issuer, 'urn:sparq:test:indexed');
  const ask = (options, query = 'ASK {?s <urn:p> ?o}') =>
    request({ query, policy: { ...policy, ...options }, nonce: '09'.repeat(32) });
  const presence = { openingProfile: 'indexed-presence' };
  // Both modes are pinned, so neither is a `missing catalogue plan`, and each
  // selects its own program.
  const table = JSON.parse(readFileSync(new URL('../assets/catalogue.json', import.meta.url)));
  const pinned = hash => table.entries.find(entry => entry.planHash === hash);
  assert.notEqual(ask({}).planHash, ask(presence).planHash);
  for (const mode of [{}, presence]) assert(pinned(ask(mode).planHash), 'pinned indexed plan');
  assert.notEqual(pinned(ask({}).planHash).vk, pinned(ask(presence).planHash).vk);
  assert.throws(() => ask({ holderBinding: {} }), /indexed holder binding/);
  assert.throws(() => ask(presence, 'ASK {?s <urn:p> ?o} LIMIT 1'), /presence requires positive ASK/);
  assert.throws(() => ask({ openedRun: 65 }), /opened run/);
});
test('the refreshed holder requires a fresh request for an indexed SCAN plan', async t => {
  const old = JSON.parse(readFileSync(new URL('./fixtures/bgp-before-indexed-scan.json', import.meta.url)));
  const clock = old.policy.notBefore;
  t.mock.method(Date, 'now', () => clock * 1000);

  await assert.rejects(prove({ request: old, credentials: [] }), /stored request reconstruction differs/);
  // The catalogue's BGP example widens the quad bound for the three envelope triples.
  const table = JSON.parse(readFileSync(new URL('../assets/catalogue.json', import.meta.url)));
  const bounds = table.entries.find(entry => entry.example.name === 'bgp').example.bounds;
  const fresh = request({ query: old.query, policy: { ...old.policy, bounds }, nonce: '0a'.repeat(32) });
  assert.notEqual(fresh.planHash, old.planHash);
  assert.notEqual(fresh.verificationKey, old.verificationKey);
  assert.equal(JSON.parse(host.hostCall('holder', JSON.stringify({ request: fresh, clock }))).planHash, fresh.planHash);
});
test('default proof preparation supplies the canonical envelope private inputs', () => {
  const fixture = JSON.parse(readFileSync(new URL('./fixtures/authenticated.json', import.meta.url)));
  const issuer = testIssuerKeygen('00'.repeat(32));
  const credential = issueFixture(issuer, canonicalGraph(''), '01'.repeat(32));
  const prepared = JSON.parse(host.hostCall('prepareProof', JSON.stringify({ request: fixture.request, credentials: [credential], clock: fixture.request.policy.notBefore })));
  const artifact = JSON.parse(readFileSync(new URL('./fixtures/layout-abi.json', import.meta.url)));
  const inputs = prepared.witnessInputs.json;
  assert(artifact.abi.parameters.some(p => p.name === 'holder_evidence' && p.visibility === 'private'));
  assert(artifact.abi.parameters.some(p => p.name === 'envelope_0' && p.visibility === 'private'));
  for (const parameter of artifact.abi.parameters) assert(Object.hasOwn(inputs, parameter.name), `missing canonical input: ${parameter.name}`);
  assert(Array.isArray(inputs.holder_evidence));
  assert.equal(typeof inputs.envelope_0, 'object');
});
test('catalogue, binary pins and keys fail closed when their stored digests differ', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'sparq-query-catalogue-test-'));
  const packageDir = fileURLToPath(new URL('../', import.meta.url));
  try {
    for (const name of ['index.js', 'package.json', 'internal']) cpSync(join(packageDir, name), join(directory, name), { recursive: true });
    for (const name of ['node_modules', 'wasm']) symlinkSync(join(packageDir, name), join(directory, name));
    cpSync(join(packageDir, 'assets'), join(directory, 'assets'), { recursive: true, filter: path => !path.endsWith('.dat') && !path.endsWith('sources.json') && (!path.endsWith('.json') || /catalogue|pins/.test(path)) });
    const api = await import(pathToFileURL(join(directory, 'index.js')));
    const fixture = JSON.parse(readFileSync(new URL('./fixtures/authenticated.json', import.meta.url)));
    const input = { query: fixture.request.query, policy: fixture.request.policy, nonce: fixture.request.nonce };
    assert.equal(api.request(input).planHash, fixture.request.planHash);
    for (const name of ['catalogue.json', 'toolchain.pins.json', `${fixture.request.planHash}.vk.hex`]) {
      const path = join(directory, 'assets', name), original = readFileSync(path);
      writeFileSync(path, name.endsWith('.hex') ? Buffer.from('00\n') : Buffer.concat([original, Buffer.from(' ')]));
      assert.throws(() => api.request(input), /digest rejected|pin data rejected/);
      writeFileSync(path, original);
    }
  } finally { rmSync(directory, { recursive: true, force: true }); }
});

test('proving refuses a catalogue program that differs from the digest pinned beside its plan hash', async t => {
  const directory = mkdtempSync(join(tmpdir(), 'sparq-query-program-test-'));
  const packageDir = fileURLToPath(new URL('../', import.meta.url));
  try {
    for (const name of ['index.js', 'wasm-prover.mjs', 'package.json', 'internal']) cpSync(join(packageDir, name), join(directory, name), { recursive: true });
    for (const name of ['node_modules', 'wasm']) symlinkSync(join(packageDir, name), join(directory, name));
    cpSync(join(packageDir, 'assets'), join(directory, 'assets'), { recursive: true, filter: path => !path.endsWith('.dat') && !path.endsWith('sources.json') && (!path.endsWith('.json') || /catalogue|pins/.test(path)) });
    const api = await import(pathToFileURL(join(directory, 'index.js')));
    const { request: stored } = JSON.parse(readFileSync(new URL('./fixtures/authenticated.json', import.meta.url)));
    t.mock.method(Date, 'now', () => stored.policy.notBefore * 1000);
    // The file name, plan hash and key still match. Only the program does not.
    writeFileSync(join(directory, 'assets', `${stored.planHash}.json`), '{}');
    await assert.rejects(api.prove({ request: stored, credentials: [], backend: 'wasm' }), /catalogue program digest rejected/);
  } finally { rmSync(directory, { recursive: true, force: true }); }
});

test('Solid consumer queries have pinned catalogue examples and native artifacts', () => {
  const table = JSON.parse(readFileSync(new URL('../assets/catalogue.json', import.meta.url)));
  for (const sample of consumerCases) {
    const entry = table.entries.find(e => e.example.name === sample.name);
    assert(entry, sample.name);
    assert.deepEqual(entry.example, sample);
  }
});

test('scoped degree requests pin both typed projections and share a plan across integer and date constants', () => {
  const issuer = testIssuerKeygen('00'.repeat(32));
  for (const suffix of ['', '-hidden']) {
    const sample = consumerCases.find(e => e.name === 'consumer-degree' + suffix);
    const policy = examplePolicy(sample, issuer, 'urn:sparq:test:catalogue');
    const withList = list => request({
      query: sample.query.replace('"BSc", "MSc"', list), policy, nonce: '09'.repeat(32),
    });
    const integers = withList('1, 2');
    const dates = withList('"2026-11-12"^^xsd:date, "2026-11-13"^^xsd:date');
    assert.equal(integers.planHash, dates.planHash);
    assert.notEqual(integers.digest, dates.digest);
    assert.notEqual(integers.planHash, withList('"BSc", "MSc"').planHash);
  }
});

test('the consumer trial plan admits the full exclusion list capacity', () => {
  const sample = consumerCases.find(e => e.name === 'consumer-trial');
  const issuer = testIssuerKeygen('00'.repeat(32));
  const policy = examplePolicy(sample, issuer, 'urn:sparq:test:catalogue');
  const nonce = '09'.repeat(32);
  const original = request({ query: sample.query, policy, nonce });
  const withExclusions = count => {
    const list = Array.from({ length: count }, (_, i) => JSON.stringify(`excluded-${i}`));
    const query = sample.query.replace('"excluded-x", "excluded-y"', list.join(', '));
    return request({ query, policy, nonce });
  };
  const expanded = withExclusions(16);
  assert.equal(expanded.planHash, original.planHash);
  assert.notEqual(expanded.digest, original.digest);
  assert.throws(() => withExclusions(17), /capacity refusal: IN list/);
});
