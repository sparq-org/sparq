import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, readdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { archiveFetch } from '../scripts/archives.mjs';

const url = 'https://github.com/noir-lang/poseidon/archive/v0.3.0.zip';
const text = async response => Buffer.from(await response.arrayBuffer()).toString();

test('a dropped archive download is repeated, then read from disk', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'archives-'));
  const answers = [() => { throw new TypeError('fetch failed'); }, () => new Response('', { status: 502 }), () => new Response('zip')];
  let calls = 0;
  const fetch = archiveFetch(async () => answers[calls++](), directory, { wait: 0 });
  assert.equal(await text(await fetch(url)), 'zip');
  assert.equal(await text(await fetch(url)), 'zip');
  assert.equal(calls, 3);
  assert.equal(readdirSync(directory).length, 1);
});

test('a missing archive and a lasting failure are reported and not kept', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'archives-'));
  let calls = 0;
  const missing = archiveFetch(async () => { calls++; return new Response('', { status: 404 }); }, directory, { wait: 0 });
  assert.equal((await missing(url)).status, 404);
  assert.equal(calls, 1);
  const lost = archiveFetch(async () => { throw new TypeError('fetch failed'); }, directory, { wait: 0 });
  await assert.rejects(lost(url), /fetch failed/);
  assert.equal(readdirSync(directory).length, 0);
});

test('other addresses pass through', async () => {
  const fetch = archiveFetch(async input => new Response(String(input)), '/nonexistent');
  assert.equal(await text(await fetch('https://crs.aztec.network/g1.dat')), 'https://crs.aztec.network/g1.dat');
});
