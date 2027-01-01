import { Worker } from 'node:worker_threads';
import { parties } from './api.js';

export { ZkExactError } from './engine.js';
export { openTrustListCache } from './trust-cache.js';
export { openQueryRecord, openReplayStore } from './node-stores.js';
export const { openVerifier, openHolder, issue, signStatusList } = parties((receive, fail) => {
  const worker = new Worker(new URL('./node-worker.js', import.meta.url));
  worker.on('message', receive);
  worker.on('error', fail);
  worker.on('exit', (code) => fail(`exit code ${code}`));
  return {
    post: (message) => worker.postMessage(message),
    stop: () => void worker.terminate(),
    idle: (yes) => (yes ? worker.unref() : worker.ref()),
  };
});
