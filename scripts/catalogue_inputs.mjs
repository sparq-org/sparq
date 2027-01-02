// Recreate every catalogue plan with a freshly compiled host. No native prover required.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { catalogueBuildDigest } from '../js/zk-query/scripts/cache.mjs';
import { examplePolicy } from '../js/zk-query/scripts/catalogue-example.mjs';
import { snapshotSources } from '../js/zk-query/scripts/sources.mjs';

const sha = bytes => createHash('sha256').update(bytes).digest('hex');
const assets = 'js/zk-query/assets/';
const read = file => readFileSync(assets + file);
const table = JSON.parse(read('catalogue.json'));
const source = sha(snapshotSources());
const tools = sha(read('toolchain.pins.json'));
assert.equal(source, table.sourceBundleSha256, 'source bundle pin differs');

const version = readFileSync('Cargo.lock', 'utf8').match(/name = "wasm-bindgen"\nversion = "([^"]+)"/)[1];
assert.equal(execFileSync('wasm-bindgen', ['--version'], { encoding: 'utf8' }).trim(), 'wasm-bindgen ' + version);
const target = resolve(process.env.CARGO_TARGET_DIR || 'target');
const dir = resolve(target, 'catalogue-inputs');
execFileSync('cargo', ['build', '--locked', '-j2', '-p', 'sparq-zk-query-wasm', '--target',
  'wasm32-unknown-unknown', '--release'], { stdio: 'inherit' });
execFileSync('wasm-bindgen', [resolve(target, 'wasm32-unknown-unknown/release/sparq_zk_query_wasm.wasm'),
  '--target', 'nodejs', '--out-dir', dir, '--out-name', 'host'], { stdio: 'inherit' });
const host = createRequire(import.meta.url)(resolve(dir, 'host.js'));
assert.equal(host.catalogueHash(), sha(read('catalogue.json')));
assert.equal(host.toolchainPinsHash(), tools);
const call = (name, data) => JSON.parse(host.hostCall(name, JSON.stringify(data)));
const issuer = call('testIssuerKeygen', '00'.repeat(32));
for (const entry of table.entries) {
  const policy = examplePolicy(entry.example, issuer, 'urn:sparq:catalogue');
  const plan = call('plan', { query: entry.example.query, policy });
  assert.equal(plan.planHash, entry.planHash);
  assert.equal(plan.packageName, entry.packageName);
  assert.equal(entry.vk, plan.planHash + '.vk.hex');
  assert.equal(entry.acir, plan.planHash + '.json');
  assert.equal(catalogueBuildDigest(plan.files, source, tools), entry.buildInputSha256, entry.planHash);
  assert.equal(sha(Buffer.from(read(entry.vk).toString().trim(), 'hex')), entry.vkSha256);
}
console.log('Reproduced build inputs and verified keys for %d catalogue entries', table.entries.length);
