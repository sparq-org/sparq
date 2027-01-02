import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { installPinnedCrs } from '../../zk-shared/crs.mjs';
import { localCrsSource } from '../scripts/crs-input.mjs';

test('only an unset CRS directory selects the default downloader', () => {
  assert.equal(localCrsSource(undefined), undefined);
  assert.throws(() => localCrsSource(''), /needs a directory/);
});

function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'query-crs-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const destination = join(root, 'installed');
  mkdirSync(destination);
  writeFileSync(join(destination, 'previous'), 'old');
  const pins = {};
  for (const i of [1, 2]) {
    const bytes = Buffer.from('part' + i);
    pins['bn254_g' + i + '.dat'] = {
      url: 'https://crs.aztec-cdn.foundation/g' + i + '.dat',
      bytes: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex'),
    };
  }
  writeFileSync(join(root, 'bn254_g1.dat'), 'part1');
  return { root, destination, pins, install: () => installPinnedCrs(pins, destination, localCrsSource(root)) };
}

test('the complete local set replaces the previous installation', t => {
  const f = fixture(t);
  writeFileSync(join(f.root, 'bn254_g2.dat'), 'part2');
  f.install();
  assert.deepEqual(readdirSync(f.destination).sort(), Object.keys(f.pins));
  for (const name of Object.keys(f.pins)) {
    assert.deepEqual(readFileSync(join(f.destination, name)), readFileSync(join(f.root, name)));
  }
});

test('missing, short, overlong or wrong local bytes leave installed data intact', t => {
  const f = fixture(t);
  assert.throws(f.install, { code: 'ENOENT' });
  for (const content of ['part', 'part22', 'other']) {
    writeFileSync(join(f.root, 'bn254_g2.dat'), content);
    assert.throws(f.install, content === 'other' ? /SHA-256 mismatch/ : /length mismatch/);
  }
  f.pins['bn254_g1.dat'].url = 'invalid';
  assert.throws(f.install, /invalid CRS pin/);
  assert.deepEqual(readdirSync(f.destination), ['previous']);
  assert.equal(readFileSync(join(f.destination, 'previous'), 'utf8'), 'old');
});
