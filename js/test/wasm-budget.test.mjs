import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { gzipSync } from 'node:zlib';

// Solid Suite SDK ADR-007, amended installed browser Wasm limits.
// https://github.com/jeswr/solid-sdk/blob/92f36c622007834c355b859c37853c93891db157/packages/rdf-engine/src/bundle.test.ts
// Keep headroom for differences between build hosts and compression libraries.
// Those stay near one percent: Node's zlib compresses this file a little less
// than the gzip command does.
const sdkBudget = { raw: 4_194_304, gzip: 1_572_864 };
const headroom = 0.03;

for (const target of ['wasm', 'wasm-node']) {
  const file = `${target}/sparq_wasm_bg.wasm`;
  test(`default ${file} fits the SDK bundle budget with headroom`, () => {
    const bytes = readFileSync(new URL(`../${file}`, import.meta.url));
    // A truncated artifact would also pass a size-only check.
    assert.ok(WebAssembly.validate(bytes), `${file} must be a valid Wasm module`);
    const sizes = { raw: bytes.byteLength, gzip: gzipSync(bytes, { level: 9 }).byteLength };
    for (const [kind, size] of Object.entries(sizes)) {
      const limit = Math.floor(sdkBudget[kind] * (1 - headroom));
      assert.ok(size <= limit, `${file} (${kind}) is ${size} bytes, exceeding the package limit of ${limit}`);
    }
  });
}
