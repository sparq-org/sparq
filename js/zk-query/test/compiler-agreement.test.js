// Research grade and not externally audited. Agreement orchestration without a toolchain.
import assert from 'node:assert/strict';
import { hash } from 'node:crypto';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { setTimeout } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { agreementCache, checkPrograms } from '../scripts/compiler-agreement.mjs';

function scratch(t) {
  const directory = mkdtempSync(join(tmpdir(), 'sparq-agreement-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  return directory;
}

const expectedStatus = () => 'agreement';
const completed = sourceHash => ({ status: 'agreement', sourceHash, circuitSize: 8 });
const inputFiles = ['scripts/compiler-agreement.mjs', 'scripts/compiler-agreement-case.mjs', 'package-lock.json', 'assets/toolchain.pins.json', 'assets/crs.pins.json', 'wasm-prover.mjs'];

function copyAgreement(directory) {
  for (const name of inputFiles) cpSync(new URL(`../${name}`, import.meta.url), join(directory, name));
  cpSync(new URL('../../zk-shared/runtime.mjs', import.meta.url), join(directory, 'internal/runtime.mjs'));
  return import(pathToFileURL(join(directory, 'scripts/compiler-agreement.mjs')));
}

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
  for (const name of ['scripts/compiler-agreement.mjs', 'scripts/compiler-agreement-case.mjs', 'internal/runtime.mjs', 'wasm-prover.mjs']) {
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
  const generated = { name: 'program', files: { 'src/main.nr': 'fn main() {}' } };
  const write = (name, contents) => {
    const path = join(root, name);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, contents);
  };
  write('scripts/compiler-control.mjs', `import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { join } from 'node:path';
export function compilerControl({ directory }) {
  assert.equal(existsSync(join(directory, 'compiler-agreement.json')), false, 'stale summary at compiler control');
}`);
  write('wasm-prover.mjs', 'export const wasmProverFits = () => true;');
  write('wasm/sparq_zk_query_wasm.cjs', `exports.hostCall = () => ${JSON.stringify(JSON.stringify(generated))};`);
  write('assets/catalogue.json', '{"compilerAgreement":{"authenticated":[]}}');
  write('assets/sources.json', '{"files":{}}');
  write('zk/noir-query/coverage.d/fixtures.json', '{}');
  write('zk/noir-query/compiler-fixtures.json', '[]');
  write('zk/sparql-evaluator/fixtures/conformance/cases.json', '{"cases":[{"id":"passing","query":"ASK {}"}]}');
  const manifest = { evidence: { compiler_fixtures: 'compiler-fixtures.json' }, cases: [{ id: 'passing', status: 'passing' }] };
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
  const [first] = await agreement(options);
  const summary = join(directory, 'compiler-agreement.json');
  assert.deepEqual(first, { case: 'passing', ...hit });
  assert.deepEqual(JSON.parse(readFileSync(summary)).cases, [first]);

  manifest.cases.push({ id: 'missing', status: 'passing' });
  writeManifest();
  await assert.rejects(agreement(options), /compiler agreement missing \(unknown program\): generate program: manifest fixture absent/);
  assert.equal(existsSync(summary), false);
  assert.deepEqual(JSON.parse(readFileSync(join(directory, 'program/agreement-result.json'))), hit);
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

test('pipeline overlaps native and portable work but serializes each stage after failures', async () => {
  const { serialStage } = await import('../scripts/compiler-agreement.mjs');
  const native = serialStage(), portable = serialStage();
  const events = [];
  const barrier = Promise.withResolvers();
  const first = native(async () => {
    events.push('native start');
    await barrier.promise;
    events.push('native fail');
    throw new Error('compile failed');
  });
  const second = native(() => events.push('next native'));
  await portable(() => events.push('portable'));
  assert.deepEqual(events, ['native start', 'portable']);
  barrier.resolve();
  await assert.rejects(first, /compile failed/);
  await second;
  assert.deepEqual(events, ['native start', 'portable', 'native fail', 'next native']);
});

test('helper stripes partition unique plans and keep aliases together', async () => {
  const { stripePrograms } = await import('../scripts/compiler-agreement.mjs');
  const plans = ['a','b','c','a','d','e','d','f','g'];
  const prepare = name => ({ name });
  assert.deepEqual(stripePrograms(plans, prepare, 0), ['a','c','e','g']);
  assert.deepEqual(stripePrograms(plans, prepare, 1), ['b','d','f']);
  assert.throws(() => stripePrograms(plans, prepare, 2), /invalid compiler stripe/);
});

test('only matching, validated helper evidence enters the coordinator cache', t => {
  const root = scratch(t);
  const helpers = [join(root, '0'), join(root, '1')];
  const local = join(root, 'local');
  const coordinator = agreementCache(local, ['current'], expectedStatus, helpers);
  const other = agreementCache(helpers[0], ['other'], expectedStatus);
  const current = agreementCache(helpers[1], ['current'], expectedStatus);
  const result = completed('program');
  other.write(result);
  assert.equal(coordinator.read('program'), undefined);
  assert.equal(existsSync(local), false);
  current.write(result);
  const path = join(helpers[1], readdirSync(helpers[1])[0]);
  const entry = JSON.parse(readFileSync(path));
  entry.result.circuitSize++;
  writeFileSync(path, JSON.stringify(entry));
  assert.equal(coordinator.read('program'), undefined);
  assert.equal(existsSync(local), false);
  current.write(result);
  assert.deepEqual(coordinator.read('program'), { ...result, cached: true, imported: true });
  assert.deepEqual(agreementCache(local, ['current'], expectedStatus).read('program'), { ...result, cached: true });
  assert.equal(coordinator.read('different'), undefined);
});

test('coordinator runs all claims in the absence of helpers and preserves their order', async t => {
  const directory = scratch(t);
  const claims = Array.from({ length: 10 }, (_, i) => ({ id: String(i) }));
  const seen = [];
  const results = await checkPrograms(claims, {
    directory, localFirst: true,
    prepare: claim => ({ name: 'plan' + claim.id, files: { plan: claim.id } }),
    check: async (_, plan, sourceHash) => {
      seen.push(plan.files.plan);
      return completed(sourceHash);
    },
  });
  assert.deepEqual(seen, ['8', '6', '4', '2', '0', '9', '7', '5', '3', '1']);
  assert.deepEqual(results.map(item => item.case), claims.map(item => item.id));
});

test('weighted work starts expensive plans early and covers every program once', async () => {
  const { schedulePrograms } = await import('../scripts/compiler-agreement.mjs');
  const names = Array.from({ length: 130 }, (_, n) => String(n));
  const long = 'query_7434756280a6f4c6b9c14d6c2912a89e9bfd2bc17871381ae35911d724291f16';
  const second = 'query_03bc47154cae90f2635973fc584079e3e19b6eb6fe921055d1f4622533c0dc52';
  names.push(long, second);
  const [left, right, own] = schedulePrograms(names, name => name);
  assert.equal(left[0], long);
  assert.equal(right[0], second);
  assert.ok(own.length > 0);
  assert.deepEqual([...left, ...right, ...own].sort(), [...names].sort());
});

test('only a fresh native-key trap receipt can stand for this attempt’s live comparison', async t => {
  const { liveProgram, liveReceipt, receiveLive } = await import('../scripts/compiler-agreement.mjs');
  const directory = scratch(t);
  const env = { GITHUB_RUN_ID: '123', GITHUB_RUN_ATTEMPT: '2', GITHUB_SHA: 'abc' };
  const status = () => 'bytecode-agreement-native-key';
  const receipt = liveReceipt(['tool', 'impl'], status, env);
  const files = { source: 'fixture' };
  const sourceHash = hash('sha256', JSON.stringify(files));
  const result = { status: 'native-key-wasm-compiler-trap', circuitSize: 1234, sourceHash };
  const diagnostic = 'WebAssembly compile: RuntimeError: unreachable';
  const data = receipt.seal(result, Buffer.from('native key'), diagnostic);
  assert.throws(() => receipt.seal(result, Buffer.alloc(0), diagnostic));
  assert.throws(() => receipt.seal(result, Buffer.from('key'), 'unknown failure'));
  for (const key of Object.keys(env)) {
    assert.equal(liveReceipt(['tool', 'impl'], status, { ...env, [key]: 'other' }).verify(data, sourceHash), undefined);
  }
  assert.equal(liveReceipt(['other'], status, env).verify(data, sourceHash), undefined);
  assert.equal(liveReceipt(['tool', 'impl'], expectedStatus, env).verify(data, sourceHash), undefined);
  assert.equal(receipt.verify(data, 'wrong'), undefined);
  assert.equal(receipt.verify({ ...data, digest: 'wrong' }, sourceHash), undefined);
  assert.equal(receipt.verify(receipt.seal({ ...result, status: 'agreement' }, Buffer.from('key'), diagnostic), sourceHash), undefined);
  let local = 0;
  const run = () => checkPrograms([{ id: 'claim' }], {
    directory, prepare: () => ({ name: liveProgram, files }),
    cache: { read: assert.fail, write: assert.fail },
    receive: source => receiveLive(directory, receipt, source, 0),
    check: async () => { local++; return result; },
  });
  await run();
  mkdirSync(join(directory, 'live'));
  const path = join(directory, 'live', 'receipt.json');
  writeFileSync(path, '{');
  await run();
  writeFileSync(path, JSON.stringify(data));
  const stale = liveReceipt(['tool', 'impl'], status, { ...env, GITHUB_RUN_ATTEMPT: '1' });
  assert.equal(await receiveLive(directory, stale, sourceHash, Date.now() + 10000), undefined);
  const [verified] = await run();
  assert.equal(verified.status, result.status);
  assert.equal(verified.liveHelper, true);
  assert.equal(verified.cached, undefined);
  assert.equal(local, 2);
});
