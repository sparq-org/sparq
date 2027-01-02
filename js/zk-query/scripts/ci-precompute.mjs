// Cache preparation only. The authoritative live bridge always visits every claim.
import assert from 'node:assert/strict';
import { hash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { snapshotSources } from './sources.mjs';
import { precompute } from './compiler-agreement.mjs';

const assets = new URL('../assets/', import.meta.url);
if (process.argv[2] === 'snapshot') {
  const bundle = snapshotSources();
  const table = JSON.parse(readFileSync(new URL('catalogue.json', assets)));
  assert.equal(hash('sha256', bundle), table.sourceBundleSha256);
  writeFileSync(new URL('sources.json', assets), bundle);
} else {
  const directory = process.env.SPARQ_QUERY_TEST_DIR;
  mkdirSync(directory, { recursive: true });
  await precompute({
    root: fileURLToPath(new URL('../../../', import.meta.url)), directory,
    nargo: process.env.SPARQ_NARGO, bb: process.env.SPARQ_BB, jobs: 1,
  }, process.argv[2] === 'live' ? 'live' : Number(process.argv[2]), Number(process.env.SPARQ_QUERY_DEADLINE));
}
