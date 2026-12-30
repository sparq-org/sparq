import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { openReplayStore } from '../src/node.js';
import { replayRules } from './store-rules.js';

const directory = mkdtempSync(join(tmpdir(), 'zk-exact-store-'));
after(() => rmSync(directory, { recursive: true }));

test('the SQLite store keeps its rules', async () => {
  await replayRules(openReplayStore, () => join(directory, 'rules.db'), assert.equal);
});

test('a store that cannot write reports it', async () => {
  const path = join(directory, 'closed.db');
  const store = await openReplayStore(path);
  store.close();
  store.close();
  const entry = { challenge: new Uint8Array(32), from: 0, until: 2 ** 40 };
  await assert.rejects(store.accept(entry));
});
