// Research grade and not externally audited. Invoked only through the live gate.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { agreement } from './compiler-agreement.mjs';
test('compiler agreement live contracts', async () => {
  const directory = process.env.SPARQ_QUERY_TEST_DIR; assert(directory, 'evidence directory required');
  const jobs = Number(process.env.SPARQ_QUERY_AGREEMENT_JOBS || '1');
  assert(Number.isSafeInteger(jobs) && jobs > 0, 'agreement job count rejected');
  await agreement({ root: fileURLToPath(new URL('../../../', import.meta.url)), directory, nargo: process.env.SPARQ_NARGO, bb: process.env.SPARQ_BB, jobs });
});
