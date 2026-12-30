// node tests/js/node.mjs DIR, after the steps in the README.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import * as api from './pkg/sparq_zk_exact_wasm.js';
import { run } from './flow.mjs';

const { memory } = api.initSync({
  module: readFileSync(new URL('./pkg/sparq_zk_exact_wasm_bg.wasm', import.meta.url)),
});
for (const input of JSON.parse(readFileSync(join(process.argv[2], 'cases.json'), 'utf8'))) {
  console.log(await run(api, input, 10), { memory: memory.buffer.byteLength });
}
