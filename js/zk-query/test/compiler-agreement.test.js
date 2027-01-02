// Research grade and not externally audited. Agreement orchestration without a toolchain.
import assert from 'node:assert/strict';
import { hash } from 'node:crypto';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { setTimeout } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { agreementCache, checkPrograms, selectPrograms } from '../scripts/compiler-agreement.mjs';

function scratch(t) {
  const directory = mkdtempSync(join(tmpdir(), 'sparq-agreement-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  return directory;
}

const expectedStatus = () => 'agreement';
const completed = sourceHash => ({ status: 'agreement', sourceHash, circuitSize: 8 });
const inputFiles = ['scripts/compiler-agreement.mjs', 'scripts/compiler-agreement-case.mjs', 'scripts/compiler-fixtures.mjs', 'package-lock.json', 'assets/toolchain.pins.json', 'assets/crs.pins.json', 'wasm-prover.mjs'];

function copyAgreement(directory) {
  for (const name of inputFiles) cpSync(new URL(`../${name}`, import.meta.url), join(directory, name));
  cpSync(new URL('../../zk-shared/runtime.mjs', import.meta.url), join(directory, 'internal/runtime.mjs'));
  return import(pathToFileURL(join(directory, 'scripts/compiler-agreement.mjs')));
}

test('program parts cover their own scope, and a representative part never claims the full one', () => {
  const claims = ['a', 'b', 'b2', 'c', 'd'].map(id => ({ id }));
  const planHash = id => id[0];
  const representative = id => ['b', 'b2', 'd'].includes(id);
  const select = part => selectPrograms(claims, planHash, part, representative);
  const joined = (...parts) => parts.flatMap(part => select(part).selected).sort();

  const full = ['a=a', 'b=b,b2', 'c=c', 'd=d'];
  assert.deepEqual(select('1/3').scope, full);
  assert.deepEqual(joined('1/3', '2/3', '3/3'), full);
  const bounded = ['b=b,b2', 'd=d'];
  assert.deepEqual(select('representative:1/2').scope, bounded);
  assert.deepEqual(joined('representative:1/2', 'representative:2/2'), bounded);
  for (const part of ['0/1', '2/1', '1/5', 'representative:1/3', 'representative:', 'other:1/1', ' 1/1']) {
    assert.throws(() => select(part), /invalid program part/, part);
  }
});

test('the agreement cache checks the program, inputs and stored entry', t => {
  const directory = scratch(t);
  const cache = agreementCache(directory, ['pins'], expectedStatus);
  const result = completed('program-source');
  assert.equal(cache.read(result.sourceHash), undefined);
  cache.write(result);
  assert.deepEqual(cache.read(result.sourceHash), { ...result, cached: true });
  assert.equal(cache.read('other-source'), undefined);
  assert.equal(agreementCache(directory, ['other pins'], expectedStatus).read(result.sourceHash), undefined);

  const [file] = readdirSync(directory);
  const path = join(directory, file);
  const entry = JSON.parse(readFileSync(path));
  writeFileSync(path, JSON.stringify({ ...entry, key: 'different-key' }));
  assert.equal(cache.read(result.sourceHash), undefined);
  writeFileSync(path, JSON.stringify({ ...entry, result: completed('other-source') }));
  assert.equal(cache.read(result.sourceHash), undefined);
  writeFileSync(path, JSON.stringify({ ...entry, result: { ...result, circuitSize: null } }));
  assert.equal(cache.read(result.sourceHash), undefined);
  writeFileSync(path, JSON.stringify({ ...entry, result: { ...result, circuitSize: result.circuitSize + 1 } }));
  assert.equal(cache.read(result.sourceHash), undefined);
  writeFileSync(path, '{');
  assert.equal(cache.read(result.sourceHash), undefined);
  cache.write(result);
  const other = completed('other-source');
  cache.write(other);
  assert.deepEqual(cache.read(result.sourceHash), { ...result, cached: true });
  assert.deepEqual(cache.read(other.sourceHash), { ...other, cached: true });
});

test('each agreement input invalidates a completed cache entry', async t => {
  const directory = scratch(t);
  const { agreementCacheInputs } = await copyAgreement(directory);
  const cache = (nargo = process.execPath, bb = process.execPath) => agreementCache(join(directory, 'cache'),
    agreementCacheInputs(nargo, bb, readFileSync(join(directory, 'assets/crs.pins.json'))), expectedStatus);
  const result = completed('program-source');
  const hit = { ...result, cached: true };
  cache().write(result);
  assert.deepEqual(cache().read(result.sourceHash), hit);

  const vary = async (label, name, change) => t.test(label, () => {
    const path = join(directory, name);
    const original = readFileSync(path, 'utf8');
    writeFileSync(path, change(original));
    try { assert.equal(cache().read(result.sourceHash), undefined); }
    finally { writeFileSync(path, original); }
    assert.deepEqual(cache().read(result.sourceHash), hit);
  });
  for (const name of ['scripts/compiler-agreement.mjs', 'scripts/compiler-agreement-case.mjs', 'scripts/compiler-fixtures.mjs', 'internal/runtime.mjs', 'wasm-prover.mjs']) {
    await vary(name, name, contents => contents + '\n');
  }
  for (const name of ['@noir-lang/noir_wasm', '@aztec/bb.js']) {
    await vary(name, 'package-lock.json', contents => {
      const lock = JSON.parse(contents);
      lock.packages[`node_modules/${name}`].version = '0.0.0';
      return JSON.stringify(lock, null, 2) + '\n';
    });
  }
  await vary('CRS pin', 'assets/crs.pins.json', contents => contents.replace(JSON.parse(contents)['bn254_g1.dat'].sha256, '0'.repeat(64)));
  await vary('native binary pin with unchanged tool versions', 'assets/toolchain.pins.json', contents => {
    const { platforms } = JSON.parse(contents);
    const { bb } = platforms[`${process.platform}-${process.arch}`] ?? platforms['linux-x64'];
    return contents.replace(bb.sha256, '0'.repeat(64));
  });
  const otherTool = join(directory, 'other-version');
  writeFileSync(otherTool, '#!/bin/sh\nprintf "%s\\n" different-version\n', { mode: 0o700 });
  assert.equal(cache(otherTool).read(result.sourceHash), undefined, 'nargo version');
  assert.equal(cache(process.execPath, otherTool).read(result.sourceHash), undefined, 'bb version');
});

test('an unset cache checks each attempt and keeps completed evidence after a failed retry', async t => {
  const claims = [{ id: 'case' }];
  const key = Buffer.from([0, 1, 255]);
  let checked = 0;
  const options = {
    directory: scratch(t),
    cache: agreementCache(undefined),
    prepare: () => ({ name: 'program', files: {} }),
    async check(work, _generated, sourceHash, step) {
      assert.deepEqual(readdirSync(work), []);
      checked++;
      if (checked === 3) await step('native compile', () => { throw new Error('retry failed'); });
      writeFileSync(join(work, 'vk'), key);
      return completed(sourceHash);
    },
  };
  const [first] = await checkPrograms(claims, options);
  assert.equal(first.cached, undefined);
  assert.deepEqual(await checkPrograms(claims, options), [first]);
  assert.equal(checked, 2);
  await assert.rejects(checkPrograms(claims, options), /compiler agreement case \(program\): native compile: retry failed/);
  assert.deepEqual(readFileSync(join(options.directory, 'program/vk')), key);
  assert.deepEqual(readdirSync(options.directory), ['program']);
});

test('a partially failing agreement rerun removes its prior summary', async t => {
  const root = scratch(t);
  const { agreement, agreementCacheInputs } = await copyAgreement(root);
  const planHash = hash('sha256', 'fixture plan');
  const generated = { name: `query_${planHash}`, planHash, files: { 'src/main.nr': 'fn main() {}' } };
  const write = (name, contents) => {
    const path = join(root, name);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, contents);
  };
  write('scripts/compiler-fixtures.mjs', `import { readFileSync } from 'node:fs';
import { join } from 'node:path';
export function compilerCases(root) {
  return JSON.parse(readFileSync(join(root, 'zk/noir-query/coverage.json'))).cases.map(row => ({
    planHash: '${planHash}', digest: '${hash('sha256', JSON.stringify(generated.files))}', ...row,
  }));
}`);
  write('scripts/compiler-control.mjs', `import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { join } from 'node:path';
export function compilerControl({ directory }) {
  assert.equal(existsSync(join(directory, 'compiler-agreement.json')), false, 'stale summary at compiler control');
}`);
  write('wasm-prover.mjs', 'export const wasmProverFits = () => true;');
  write('wasm/sparq_zk_query_wasm.cjs', `exports.hostCall = (operation, input) => {
    const assert = require('node:assert/strict');
    assert.equal(operation, 'testCorpusFixture');
    const descriptor = JSON.parse(input);
    if (descriptor.id === 'expression') {
      assert.equal(descriptor.rows_per_table, 2);
      assert.equal(descriptor.signed_profile, 'wide');
    }
    return ${JSON.stringify(JSON.stringify(generated))};
  };`);
  write('assets/catalogue.json', '{"compilerAgreement":{"authenticated":[]}}');
  write('assets/sources.json', '{"files":{}}');
  const fragment = { fixtures: [{ id: 'expression', query: 'ASK { FILTER(BOUND(?x)) }', rows_per_table: 2, signed_profile: 'wide' }] };
  write('zk/noir-query/coverage.d/fixtures.json', JSON.stringify(fragment));
  write('zk/noir-query/compiler-fixtures.json', '[]');
  write('zk/sparql-evaluator/fixtures/conformance/cases.json', '{"cases":[{"id":"passing","query":"ASK {}"}]}');
  const manifest = { evidence: { compiler_fixtures: 'compiler-fixtures.json' }, cases: [
    { id: 'passing', status: 'passing' }, { id: 'expression', status: 'passing' },
  ] };
  const writeManifest = () => write('zk/noir-query/coverage.json', JSON.stringify(manifest));
  writeManifest();

  const directory = join(root, 'evidence'), cacheDir = join(root, 'cache');
  const options = { root, directory, nargo: process.execPath, bb: process.execPath };
  const { SPARQ_QUERY_AGREEMENT_CACHE: previous } = process.env;
  process.env.SPARQ_QUERY_AGREEMENT_CACHE = cacheDir;
  t.after(() => {
    if (previous === undefined) delete process.env.SPARQ_QUERY_AGREEMENT_CACHE;
    else process.env.SPARQ_QUERY_AGREEMENT_CACHE = previous;
  });
  const pins = readFileSync(join(root, 'assets/crs.pins.json'));
  const sourceHash = hash('sha256', JSON.stringify(generated.files));
  agreementCache(cacheDir, agreementCacheInputs(options.nargo, options.bb, pins), expectedStatus).write(completed(sourceHash));
  const hit = { ...completed(sourceHash), cached: true };
  const results = await agreement(options);
  const summary = join(directory, 'compiler-agreement.json');
  assert.deepEqual(results, [{ case: 'passing', ...hit }, { case: 'expression', ...hit }]);
  assert.deepEqual(JSON.parse(readFileSync(summary)).cases, results);

  manifest.cases[0].planHash = 'different';
  writeManifest();
  await assert.rejects(agreement(options), /native and WebAssembly operator plans differ/);
  assert.equal(existsSync(summary), false);
  delete manifest.cases[0].planHash;
  manifest.cases[0].digest = 'different';
  writeManifest();
  await assert.rejects(agreement(options), /native and WebAssembly sources differ/);
  assert.equal(existsSync(summary), false);
  delete manifest.cases[0].digest;
  manifest.cases.push({ id: 'missing', status: 'passing' });
  writeManifest();
  await assert.rejects(agreement(options), /compiler agreement missing \(unknown program\): generate program: manifest fixture absent/);
  assert.equal(existsSync(summary), false);
  assert.deepEqual(JSON.parse(readFileSync(join(directory, generated.name, 'agreement-result.json'))), hit);

  write('zk/noir-query/coverage.d/duplicate.json', JSON.stringify(fragment));
  await assert.rejects(agreement(options), /duplicate coverage fixture: expression/);
});

test('one pass reports all failures and retains completed program checks', async t => {
  const directory = scratch(t);
  const cache = agreementCache(join(directory, 'cache'), ['pins'], expectedStatus);
  const claims = [
    { id: 'a', name: 'bad-compile' },
    { id: 'b', name: 'ok' },
    { id: 'c', name: 'bad-key' },
    { id: 'd', name: 'bad-compile' },
    { id: 'e', name: 'known-trap' },
    { id: 'f', name: 'bad-query' },
  ];
  const checked = new Map();
  const evidence = directory => JSON.parse(readFileSync(join(directory, 'ok/agreement-result.json')));
  const options = {
    directory,
    cache,
    prepare({ name }) {
      if (name === 'bad-query') throw 'SPARQL parse error: expected SELECT';
      return { name, files: { 'src/main.nr': name } };
    },
    async check(work, { name }, sourceHash, step) {
      assert(!checked.has(name), 'duplicate program reached the toolchain');
      checked.set(name, sourceHash);
      if (name === 'bad-compile') await step('native compile', () => { throw Object.assign(new Error('compile failed'), { stderr: 'first line\nsecond line\nthird line\nlast line\n' }); });
      if (name === 'bad-key') await step('key agreement', () => { throw new Error('keys differ'); });
      writeFileSync(join(work, 'vk'), 'native key');
      if (name === 'known-trap') return { ...completed(sourceHash), status: 'native-key-wasm-compiler-trap' };
      return completed(sourceHash);
    },
  };

  await assert.rejects(checkPrograms(claims, options), {
    message: 'compiler agreement failures:\ncompiler agreement a (bad-compile): native compile: second line | third line | last line\ncompiler agreement c (bad-key): key agreement: keys differ\ncompiler agreement f (unknown program): generate program: SPARQL parse error: expected SELECT',
  });
  assert.deepEqual([...checked.keys()], ['bad-compile', 'ok', 'bad-key', 'known-trap']);
  const success = completed(checked.get('ok'));
  assert.deepEqual(evidence(directory), success);
  assert.equal(readFileSync(join(directory, 'ok/vk'), 'utf8'), 'native key');
  for (const name of ['bad-compile', 'bad-key', 'known-trap']) assert.equal(cache.read(checked.get(name)), undefined);

  const hit = { ...success, cached: true };
  for (const evidenceDir of [scratch(t), directory]) {
    const results = await checkPrograms([claims[1], { id: 'alias', name: 'ok' }], { ...options, directory: evidenceDir });
    assert.deepEqual(results, [{ case: 'b', ...hit }, { case: 'alias', ...hit }]);
    assert.deepEqual(evidence(evidenceDir), hit);
    assert.deepEqual(readdirSync(join(evidenceDir, 'ok')), ['agreement-result.json']);
  }
  await assert.rejects(checkPrograms([claims[1], { id: 'different', name: 'ok' }], {
    ...options,
    prepare: claim => claim.id === 'different' ? { name: 'ok', files: {} } : options.prepare(claim),
  }), /compiler agreement different \(ok\): plan source identity: one plan hash generated different programs/);
});

test('parallel jobs keep claim order, check each program once and report every failure', async t => {
  const names = ['slow', 'bad', 'quick', 'slow', 'last'];
  const claims = names.map((name, id) => ({ id, name }));
  const started = [];
  let active = 0, peak = 0;
  const run = (claims, jobs) => checkPrograms(claims, {
    directory: scratch(t),
    jobs,
    prepare: ({ name }) => ({ name, files: { name } }),
    async check(_work, { name }, sourceHash, step) {
      started.push(name);
      peak = Math.max(peak, ++active);
      await setTimeout(name === 'slow' ? 50 : 1);
      active--;
      if (name === 'bad') await step('native compile', () => { throw new Error('refused'); });
      return completed(sourceHash);
    },
  });
  await assert.rejects(run(claims, 2), { message: 'compiler agreement failures:\ncompiler agreement 1 (bad): native compile: refused' });
  assert.deepEqual(started, ['slow', 'bad', 'quick', 'last']);
  assert.equal(peak, 2);
  const passing = claims.filter(({ name }) => name !== 'bad');
  assert.deepEqual((await run(passing, 3)).map(result => result.case), [0, 2, 3, 4]);
});
