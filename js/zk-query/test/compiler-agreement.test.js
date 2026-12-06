// Research grade and not externally audited. Agreement orchestration without a toolchain.
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { pathToFileURL } from 'node:url';
import { agreementCache, checkPrograms } from '../scripts/compiler-agreement.mjs';

function scratch(t) {
  const directory = mkdtempSync(join(tmpdir(), 'sparq-agreement-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  return directory;
}

const expectedStatus = () => 'agreement';
const completed = sourceHash => ({ status: 'agreement', sourceHash, circuitSize: 8 });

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

test('a new native binary pin invalidates the cache with unchanged tool versions', async t => {
  const directory = scratch(t);
  for (const name of ['scripts/compiler-agreement.mjs', 'scripts/compiler-agreement-case.mjs', 'package-lock.json', 'assets/toolchain.pins.json', 'wasm-prover.mjs']) {
    cpSync(new URL(`../${name}`, import.meta.url), join(directory, name));
  }
  cpSync(new URL('../../zk-shared/runtime.mjs', import.meta.url), join(directory, 'internal/runtime.mjs'));
  const { agreementCacheInputs } = await import(pathToFileURL(join(directory, 'scripts/compiler-agreement.mjs')));
  const pinsPath = join(directory, 'assets/toolchain.pins.json');
  const original = readFileSync(pinsPath);
  const pins = JSON.parse(original);
  const { bb } = pins.platforms[`${process.platform}-${process.arch}`] ?? pins.platforms['linux-x64'];
  const cache = () => agreementCache(join(directory, 'cache'), agreementCacheInputs(process.execPath, process.execPath, 'fixed CRS pins'), expectedStatus);
  const result = completed('program-source');
  cache().write(result);
  assert.deepEqual(cache().read(result.sourceHash), { ...result, cached: true });
  writeFileSync(pinsPath, original.toString().replace(bb.sha256, '0'.repeat(64)));
  assert.equal(cache().read(result.sourceHash), undefined);
});

test('an unset cache runs the check each time with fresh evidence', t => {
  const claims = [{ id: 'case' }];
  let checked = 0;
  const options = {
    directory: scratch(t),
    cache: agreementCache(undefined),
    prepare: () => ({ name: 'program', files: {} }),
    check(work, _generated, sourceHash) {
      assert.deepEqual(readdirSync(work), []);
      writeFileSync(join(work, 'vk'), 'native key');
      checked++;
      return completed(sourceHash);
    },
  };
  const [first] = checkPrograms(claims, options);
  assert.equal(first.cached, undefined);
  assert.deepEqual(checkPrograms(claims, options), [first]);
  assert.equal(checked, 2);
});

test('one pass reports all failures and retains completed program checks', t => {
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
    check(work, { name }, sourceHash, step) {
      assert(!checked.has(name), 'duplicate program reached the toolchain');
      checked.set(name, sourceHash);
      if (name === 'bad-compile') step('native compile', () => { throw Object.assign(new Error('compile failed'), { stderr: 'first line\nsecond line\nthird line\nlast line\n' }); });
      if (name === 'bad-key') step('key agreement', () => { throw new Error('keys differ'); });
      writeFileSync(join(work, 'vk'), 'native key');
      if (name === 'known-trap') return { ...completed(sourceHash), status: 'native-key-wasm-compiler-trap' };
      return completed(sourceHash);
    },
  };

  assert.throws(() => checkPrograms(claims, options), {
    message: 'compiler agreement failures:\ncompiler agreement a (bad-compile): native compile: second line | third line | last line\ncompiler agreement c (bad-key): key agreement: keys differ\ncompiler agreement f (unknown program): generate program: SPARQL parse error: expected SELECT',
  });
  assert.deepEqual([...checked.keys()], ['bad-compile', 'ok', 'bad-key', 'known-trap']);
  const success = completed(checked.get('ok'));
  assert.deepEqual(evidence(directory), success);
  assert.equal(readFileSync(join(directory, 'ok/vk'), 'utf8'), 'native key');
  for (const name of ['bad-compile', 'bad-key', 'known-trap']) assert.equal(cache.read(checked.get(name)), undefined);

  const hit = { ...success, cached: true };
  for (const evidenceDir of [scratch(t), directory]) {
    const results = checkPrograms([claims[1], { id: 'alias', name: 'ok' }], { ...options, directory: evidenceDir });
    assert.deepEqual(results, [{ case: 'b', ...hit }, { case: 'alias', ...hit }]);
    assert.deepEqual(evidence(evidenceDir), hit);
    assert.deepEqual(readdirSync(join(evidenceDir, 'ok')), ['agreement-result.json']);
  }
  assert.throws(() => checkPrograms([claims[1], { id: 'different', name: 'ok' }], {
    ...options,
    prepare: claim => claim.id === 'different' ? { name: 'ok', files: {} } : options.prepare(claim),
  }), /compiler agreement different \(ok\): plan source identity: one plan hash generated different programs/);
});
