import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { prove } from '../index.js';
import { filterProofTests, preparedMember } from './helpers/filter-proofs.js';
import { filterFixture } from './helpers/filters.js';
import { privatePackage } from './helpers/private-package.js';

filterProofTests(false);

test('negative integer constants retain the native unsigned refusal', async () => {
  for (const constant of ['-1', '"-1"^^xsd:integer']) {
    const f = filterFixture('integer');
    f.query = f.query.replace('18446744073709551614', constant);
    await assert.rejects(prove(f), /outside disclosure fragment: (FILTER expression|canonical nonnegative integer FILTER bound)/);
  }
});

test('missing filter registry entries refuse both proving and verification', async () => {
  const { prove, verify, assets } = await privatePackage();
  for (const type of ['date', 'integer']) {
    const f = filterFixture(type);
    const { presentation } = await prove(f);
    const member = preparedMember(f);
    const path = new URL('members.json', assets);
    const original = readFileSync(path);
    try {
      writeFileSync(path, JSON.stringify(JSON.parse(original).filter(entry => entry.member !== member)));
      await assert.rejects(prove(f), /canonical member or VK rejected/);
      const checked = await verify({ expectedQuery: f.query, presentation, policy: f.policy, nonce: f.nonce, seenNonces: new Set() });
      assert.deepEqual(checked, { verified: false, released: [], reason: 'canonical member or VK rejected' });
    } finally { writeFileSync(path, original); }
  }
});
