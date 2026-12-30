import assert from 'node:assert/strict';
import { test } from 'node:test';

import { checkOwlDl, init, openOdrlPolicy } from '../dist/index.js';
import { watchFetchGlobals } from './helpers/watch-fetch-globals.mjs';

test('initialising the wasm bundles in Node does not load fetch (#3351)', async () => {
  const read = watchFetchGlobals();
  await init();
  assert.deepEqual(read, [], 'main bundle');
  await checkOwlDl('<http://ex/a> a <http://ex/C> .');
  assert.deepEqual(read, [], 'OWL DL bundle');
  (await openOdrlPolicy('')).free();
  assert.deepEqual(read, [], 'policy bundle');
});
