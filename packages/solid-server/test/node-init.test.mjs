import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createSolidPod } from '../src/index.js';
import { watchFetchGlobals } from '../../../js/test/helpers/watch-fetch-globals.mjs';

test('creating a pod in Node does not load fetch (#3351)', async () => {
  const read = watchFetchGlobals();
  const pod = await createSolidPod({ baseUrl: 'http://pod.test' });
  pod.free();
  assert.deepEqual(read, []);
});
