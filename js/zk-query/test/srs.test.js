// Research grade and not externally audited.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { srsPointsForKey } from '../internal/runtime.mjs';
test('every catalogue key fits the pinned SRS and rejects one point too few', () => {
  const table = JSON.parse(readFileSync(new URL('../assets/catalogue.json', import.meta.url)));
  const pins = JSON.parse(readFileSync(new URL('../assets/crs.pins.json', import.meta.url)));
  const withPoints = count => ({ ...pins, 'bn254_g1.dat': { ...pins['bn254_g1.dat'], bytes: count * 64 } });
  assert.ok(table.entries.length);
  for (const entry of table.entries) {
    const key = Buffer.from(readFileSync(new URL('../assets/' + entry.vk, import.meta.url), 'utf8').trim(), 'hex');
    const count = srsPointsForKey(key, pins);
    assert.equal(srsPointsForKey(key, withPoints(count)), count, entry.example.name);
    assert.throws(() => srsPointsForKey(key, withPoints(count - 1)), /exceeds bundled CRS/, entry.example.name);
  }
  assert.throws(() => srsPointsForKey(Buffer.alloc(0), pins), /key header rejected/);
});
