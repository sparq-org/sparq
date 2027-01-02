import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, readdirSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { archiveFetch } from '../scripts/archives.mjs';

const url = 'https://github.com/noir-lang/poseidon/archive/v0.3.0.zip';
const commit = 'a'.repeat(40);
const options = { wait: 0, locked: { 'https://github.com/noir-lang/poseidon': { tag: 'v0.3.0', commit } } };
const archive = `PK\x03\x04 sources (\x00${commit}`;
const text = async response => Buffer.from(await response.arrayBuffer()).toString();

test('a dropped or damaged archive download is repeated, then read from disk', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'archives-'));
  const answers = [
    () => { throw new TypeError('fetch failed'); },
    () => new Response('', { status: 502 }),
    () => new Response('<html>try again</html>'),
    () => new Response(archive),
  ];
  let calls = 0;
  const fetch = archiveFetch(async () => answers[calls++](), directory, options);
  assert.equal(await text(await fetch(url)), archive);
  assert.equal(await text(await fetch(url)), archive);
  assert.equal(calls, 4);
  assert.equal(readdirSync(directory).length, 1);
});

test('a damaged copy on disk is downloaded again', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'archives-'));
  let calls = 0;
  const fetch = archiveFetch(async () => { calls++; return new Response(archive); }, directory, options);
  await fetch(url);
  const [name] = readdirSync(directory);
  writeFileSync(join(directory, name), archive.slice(0, -1));
  assert.equal(await text(await fetch(url)), archive);
  assert.equal(calls, 2);
});

test('an archive of another commit or tag is refused and not kept', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'archives-'));
  const other = archive.replace(commit, 'b'.repeat(40));
  const fetch = archiveFetch(async () => new Response(other), directory, options);
  await assert.rejects(fetch(url), /differs from its lock/);
  await assert.rejects(fetch(url.replace('v0.3.0', 'v0.4.0')), /not in the lock/);
  assert.equal(readdirSync(directory).length, 0);
});

test('a missing archive and a lasting failure are reported and not kept', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'archives-'));
  let calls = 0;
  const missing = archiveFetch(async () => { calls++; return new Response('', { status: 404 }); }, directory, options);
  assert.equal((await missing(url)).status, 404);
  assert.equal(calls, 1);
  const lost = archiveFetch(async () => { throw new TypeError('fetch failed'); }, directory, options);
  await assert.rejects(lost(url), /fetch failed/);
  assert.equal(readdirSync(directory).length, 0);
});

test('other addresses pass through', async () => {
  const fetch = archiveFetch(async input => new Response(String(input)), '/nonexistent', options);
  assert.equal(await text(await fetch('https://crs.aztec.network/g1.dat')), 'https://crs.aztec.network/g1.dat');
});
