import { readFileSync } from 'node:fs';
import { parentPort } from 'node:worker_threads';
import * as api from '../wasm/sparq_zk_exact_wasm.js';
import { serve } from './worker.js';

api.initSync({
  module: readFileSync(new URL('../wasm/sparq_zk_exact_wasm_bg.wasm', import.meta.url)),
});
parentPort.on('message', serve(api, (message) => parentPort.postMessage(message)));
