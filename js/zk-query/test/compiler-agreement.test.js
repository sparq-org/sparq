// Research grade and not externally audited. Agreement orchestration without a toolchain.
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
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
  writeFileSync(path, '{');
  assert.equal(cache.read(result.sourceHash), undefined);
  cache.write(result);
  const other = completed('other-source');
  cache.write(other);
  assert.deepEqual(cache.read(result.sourceHash), { ...result, cached: true });
  assert.deepEqual(cache.read(other.sourceHash), { ...other, cached: true });
});

test('an unset cache runs the check each time with fresh evidence', () => {
  const claims = [{ id: 'case' }];
  let checked = 0;
  const options = {
    cache: agreementCache(undefined),
    prepare: () => ({ name: 'program', files: {} }),
    check: (_generated, sourceHash) => { checked++; return completed(sourceHash); },
    record() {},
  };
  const [first] = checkPrograms(claims, options);
  assert.equal(first.cached, undefined);
  assert.deepEqual(checkPrograms(claims, options), [first]);
  assert.equal(checked, 2);
});

test('one pass reports all failures and retains completed program checks', t => {
  const directory = scratch(t);
  const cache = agreementCache(directory, ['pins'], expectedStatus);
  const claims = [
    { id: 'a', name: 'bad-compile' },
    { id: 'b', name: 'ok' },
    { id: 'c', name: 'bad-key' },
    { id: 'd', name: 'bad-compile' },
    { id: 'e', name: 'known-trap' },
  ];
  const checked = new Map(), evidence = new Map();
  const options = {
    cache,
    prepare: ({ name }) => ({ name, files: { 'src/main.nr': name } }),
    check({ name }, sourceHash, step) {
      assert(!checked.has(name), 'duplicate program reached the toolchain');
      checked.set(name, sourceHash);
      if (name === 'bad-compile') step('native compile', () => { throw Object.assign(new Error('compile failed'), { stderr: 'first line\nsecond line\nthird line\nlast line\n' }); });
      if (name === 'bad-key') step('key agreement', () => { throw new Error('keys differ'); });
      if (name === 'known-trap') return { ...completed(sourceHash), status: 'native-key-wasm-compiler-trap' };
      return completed(sourceHash);
    },
    record: (name, result) => evidence.set(name, result),
  };

  assert.throws(() => checkPrograms(claims, options), {
    message: 'compiler agreement failures:\ncompiler agreement a (bad-compile): native compile: second line | third line | last line\ncompiler agreement c (bad-key): key agreement: keys differ',
  });
  assert.deepEqual([...checked.keys()], ['bad-compile', 'ok', 'bad-key', 'known-trap']);
  const success = completed(checked.get('ok'));
  assert.deepEqual(evidence.get('ok'), success);
  for (const name of ['bad-compile', 'bad-key', 'known-trap']) assert.equal(cache.read(checked.get(name)), undefined);

  const hit = { ...success, cached: true };
  const results = checkPrograms([claims[1], { id: 'alias', name: 'ok' }], options);
  assert.deepEqual(results, [{ case: 'b', ...hit }, { case: 'alias', ...hit }]);
  assert.deepEqual(evidence.get('ok'), hit);
  assert.throws(() => checkPrograms([claims[1], { id: 'different', name: 'ok' }], {
    ...options,
    prepare: claim => claim.id === 'different' ? { name: 'ok', files: {} } : options.prepare(claim),
  }), /compiler agreement different \(ok\): plan source identity: one plan hash generated different programs/);
});
