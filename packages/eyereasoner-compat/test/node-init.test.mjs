import assert from 'node:assert/strict';
import { test } from 'node:test';

import { n3reasoner } from '../dist/index.js';
import { watchFetchGlobals } from '../../../js/test/helpers/watch-fetch-globals.mjs';

test('initialising the reasoner bundle in Node does not load fetch (#3351)', async () => {
  const read = watchFetchGlobals();
  await n3reasoner('<http://ex/a> <http://ex/p> <http://ex/b> .');
  assert.deepEqual(read, []);
});
