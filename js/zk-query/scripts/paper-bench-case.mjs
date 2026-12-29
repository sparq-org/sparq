import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { request, prove, verify, testIssuerKeygen } from '../index.js';
import { examplePolicy } from './catalogue-example.mjs';
import { consumerCases } from './consumer-cases.mjs';
import { targetFixture, targetNames } from './solid-targets.mjs';
import { canonicalGraph, issueFixture } from './test-credentials.mjs';

const table = JSON.parse(readFileSync(new URL('../assets/catalogue.json', import.meta.url)));
const n0 = [{ name: 'authenticated-smoke', sources: [canonicalGraph('')] },
  ...JSON.parse(readFileSync(new URL('../test/fixtures/n0.json', import.meta.url)))];
const xsd = 'http://www.w3.org/2001/XMLSchema#';
const trueRow = [[`"true"^^<${xsd}boolean>`]];
const wasmRefusal = 'catalogue plan requires the native prover backend';

function n0Fixture(name) {
  const index = n0.findIndex(sample => sample.name === name);
  if (index < 0) throw new Error(`N0 fixture missing for ${name}`);
  const issuer = testIssuerKeygen('00'.repeat(32));
  const credentials = n0[index].sources.map((graph, slot) =>
    issueFixture(issuer, graph, (index + slot + 1).toString(16).padStart(2, '0').repeat(32)));
  return { credentials, issuer };
}

function consumerFixture(name) {
  assert(consumerCases.some(sample => sample.name === name), `consumer fixture missing for ${name}`);
  if (name.startsWith('consumer-degree')) {
    const issuer = testIssuerKeygen('40'.repeat(32));
    const iri = 'urn:fictional:degree-recognition:university';
    const object = name.includes('-typed') ? `"2"^^<${xsd}integer>` : '"BSc"';
    const graph = canonicalGraph(`<urn:subject> <urn:claim:degree.level> ${object} .\n`)
      .replace('<urn:issuer>', `<${iri}>`);
    return {
      credentials: [issueFixture(issuer, graph, '60'.repeat(32))],
      policy: {
        trustedIssuers: [issuer.publicKey],
        trustMembers: [{ issuer: iri, verificationMethod: 'urn:method', publicKey: issuer.publicKey }],
      },
      expectedRows: [[name.endsWith('-hidden') ? '<urn:subject>' : object]],
    };
  }
  const targets = {
    'consumer-insurance-count': '1a', 'consumer-insurance-absence': '1b',
    'consumer-trial': '2', 'consumer-recycled-min': '3',
  };
  const fixture = targetFixture(targets[name], 'honest', claims => name === 'consumer-trial'
    ? claims.split('\n').filter(line => !line.includes('<https://w3id.org/jeswr/awp#period')).join('\n')
      + `<urn:subject> <urn:claim:trial.medication-complete> "true"^^<${xsd}boolean> .\n`
    : claims);
  return { ...fixture, expectedRows: trueRow };
}

function fixtureFor(name) {
  const target = Object.keys(targetNames).find(key => targetNames[key] === name);
  if (target) {
    const expectedRows = target === '3-having' ? [['<urn:fictional:recycled-content:lot>']] : trueRow;
    return { ...targetFixture(target), expectedRows };
  }
  if (name.startsWith('consumer-')) return consumerFixture(name);
  return n0Fixture(name);
}

function expectedN0(result, name) {
  const rdfType = '<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>';
  const issuer = '<https://www.w3.org/2018/credentials#issuer>';
  const subject = '<https://www.w3.org/2018/credentials#credentialSubject>';
  const integer = n => `"${n}"^^<${xsd}integer>`;
  const a = '<urn:a>', b = '<urn:b>', p = '<urn:p>';
  const expected = {
    'authenticated-smoke': { boolean: true }, 'ask-true': { boolean: true },
    'ask-false': { boolean: false },
    bgp: { variables: ['s', 'x'], rows: [[a, integer(1)], [b, integer(2)]] },
    'join-one-credential': { variables: ['s'], rows: [[a], [b]] },
    'join-two-credentials': { variables: ['s'], rows: [[a], [b]] },
    'integer-range': { variables: ['s'], rows: [[a]] },
    'date-range': { variables: ['s'], rows: [[a]] },
    membership: { variables: ['s'], rows: [[a]] },
    values: { variables: ['s'], rows: [[a], [a], [b]] },
    'projection-bag': { variables: ['p'], rows: [[p], [p], [issuer], [rdfType], [subject]] },
    distinct: { variables: ['p'], rows: [[p], [issuer], [rdfType], [subject]] },
  };
  // Without ORDER BY the slice may select either eligible row.
  if (name === 'slice') {
    assert.deepEqual(result.variables, ['s']);
    assert.equal(result.rows.length, 1);
    assert.equal(result.rows[0].length, 1);
    assert([a, b].includes(result.rows[0][0]));
    return;
  }
  assert(expected[name], `expected answer missing for ${name}`);
  if ('boolean' in expected[name]) assert.deepEqual(result, expected[name]);
  else {
    assert.deepEqual(result.variables, expected[name].variables);
    assert.deepEqual(sortedRows(result.rows), sortedRows(expected[name].rows));
  }
}

const sortedRows = rows => rows.map(row => JSON.stringify(row)).sort();

// Evaluate the signed claims with sparq-engine outside both proof timers.
function engineAnswer(query, credentials, policy) {
  const root = fileURLToPath(new URL('../../../', import.meta.url));
  const target = resolve(root, process.env.CARGO_TARGET_DIR ?? 'target');
  const binary = ['release', 'debug'].map(profile => resolve(target, profile, 'examples/paper_bench')).find(existsSync);
  assert(binary, 'build the Rust paper_bench example for the sparq-engine comparison');
  const documents = credentials.map(credential => {
    const members = policy.trustMembers.filter(member => member.publicKey === credential.issuer);
    assert.equal(members.length, 1, 'fixture must identify one authorized signer per key');
    return { claims: credential.graphNQuads, issuer: members[0].issuer };
  });
  return JSON.parse(execFileSync(binary, ['__engine-answer'], {
    input: JSON.stringify({ query, documents }), encoding: 'utf8',
  }));
}

function checkFixture(answer, name, fixture) {
  if (!fixture.expectedRows) return expectedN0(answer, name);
  const variable = name === 'target-recycled-having' ? 'lot'
    : name.startsWith('consumer-degree') ? (name.endsWith('-hidden') ? 'subject' : 'value') : 'result';
  assert.deepEqual(answer.variables, [variable]);
  assert.deepEqual(sortedRows(answer.rows), sortedRows(fixture.expectedRows));
}

async function measure(name, type, rep, record) {
  const entry = table.entries.find(candidate => candidate.example.name === name);
  assert(entry, `unknown catalogue entry ${name}`);
  const fixture = fixtureFor(name);
  const issuer = fixture.issuer ?? { publicKey: fixture.policy.trustedIssuers[0] };
  const policy = {
    ...examplePolicy(entry.example, issuer, 'urn:sparq:paper-bench:verifier'),
    ...fixture.policy, notBefore: 0, notAfter: 32503680000,
  };
  record.credential_count = fixture.credentials.length;
  record.credential_quad_counts = fixture.credentials.map(credential => credential.count);
  record.credential_details = fixture.credentials.map((credential, slot) => ({
    issuer: policy.trustMembers.find(member => member.publicKey === credential.issuer)?.issuer ?? null,
    quads_present: credential.count,
    quad_bound: policy.credentialQuadBounds?.[slot] ?? policy.bounds.quadsPerCredential,
  }));
  record.verifiers = [{ name: 'Node catalogue API with bb.js', outcome: 'not-attempted' }];
  const nonce = (BigInt(rep) + 1n).toString(16).padStart(64, '0');
  let stored = request({ query: entry.example.query, policy, nonce });
  assert.equal(stored.planHash, entry.planHash);
  const backend = { type };
  if (name === 'authenticated-smoke') {
    const host = createRequire(import.meta.url)('../wasm/sparq_zk_query_wasm.cjs');
    backend.presentationSaltHex = '03'.repeat(32);
    const prepared = JSON.parse(host.hostCall('prepareProof', JSON.stringify({
      request: stored, credentials: fixture.credentials, clock: Math.floor(Date.now() / 1000),
      presentationSaltHex: backend.presentationSaltHex,
    })));
    stored = request({
      query: stored.query, policy: { ...stored.policy, inputCommitment: prepared.presentationSkeleton.inputCommitment }, nonce,
    });
  }
  record.request_digest = stored.digest;
  const start = performance.now();
  let proved;
  try {
    proved = await prove({ ...fixture, request: stored, backend });
  } catch (error) {
    if (type === 'wasm' && !entry.wasmProving && error.message === wasmRefusal) {
      record.status = 'skipped';
      record.skip_reason = error.message;
      return;
    }
    throw error;
  } finally {
    record.node_prove_ms = performance.now() - start;
  }
  assert(type === 'native' || entry.wasmProving, 'non-catalogued wasm proof was accepted');
  const { presentation, result } = proved;
  record.proof_bytes = Buffer.from(presentation.proof, 'hex').length;
  record.presentation_bytes = Buffer.byteLength(JSON.stringify(presentation));
  record.answer = result;
  record.verify_scope = {
    node_verify_ms: { backend: 'Node bb.js', scope: 'answer presentation including backend initialization', includes_process_start: false },
  };
  const verifyStart = performance.now();
  const checked = await verify({ request: stored, presentation, seenNonces: new Set() });
  record.node_verify_ms = performance.now() - verifyStart;
  record.verified = checked.verified;
  record.verifiers[0].outcome = checked.verified ? 'ok' : 'failed';
  assert.equal(checked.verified, true, checked.reason);
  assert.deepEqual(checked.released, result);
  record.answer_matches = false;
  checkFixture(result, name, fixture);
  record.answer_matches = true;
  record.engine_answer_matches = false;
  const engine = engineAnswer(stored.query, fixture.credentials, policy);
  record.engine_answer = engine;
  checkFixture(engine, name, fixture);
  // A slice without ORDER BY may choose a different eligible solution.
  if (name !== 'slice') {
    if ('boolean' in engine) assert.deepEqual(result, engine);
    else {
      assert.deepEqual(result.variables, engine.variables);
      assert.deepEqual(sortedRows(result.rows), sortedRows(engine.rows));
    }
  }
  record.engine_answer_matches = true;
  record.status = 'ok';
}

const [name, backend, rep] = process.argv.slice(2);
const record = { status: 'failed' };
try {
  await measure(name, backend, Number(rep), record);
} catch (error) {
  record.error = error.stack || String(error);
} finally {
  record.node_resource_max_rss_kib = process.resourceUsage().maxRSS;
  writeFileSync(3, JSON.stringify(record) + '\n');
}
