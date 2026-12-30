import init, * as api from '../wasm/sparq_zk_exact_wasm.js';
import { serve } from './worker.js';

const handle = serve(
  init().then(() => api),
  (message) => postMessage(message),
);
onmessage = ({ data }) => handle(data);
