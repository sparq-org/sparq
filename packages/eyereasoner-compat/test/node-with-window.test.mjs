// Test set-ups such as jsdom give Node a `window`. The package still reads its engine from disk.
import assert from 'node:assert/strict';
import { test } from 'node:test';

test('the engine loads in Node with a global window', async () => {
  globalThis.window = globalThis;
  const { n3reasoner } = await import('../dist/index.js');
  assert.equal(await n3reasoner('<u:a> <u:b> <u:c> .', undefined, { output: 'deductive_closure' }), '<u:a> <u:b> <u:c> .\n');
});
