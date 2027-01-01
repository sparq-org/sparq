import { parties } from './api.js';

export { ZkExactError } from './engine.js';
export { openTrustListCache } from './trust-cache.js';
export { openQueryRecord, openReplayStore } from './browser-stores.js';
export const { openVerifier, openHolder, issue, signStatusList } = parties((receive, fail) => {
  const worker = new Worker(new URL('./browser-worker.js', import.meta.url), { type: 'module' });
  worker.onmessage = ({ data }) => receive(data);
  worker.onerror = ({ message }) => fail(message ?? 'the worker did not load');
  return {
    post: (message) => worker.postMessage(message),
    stop: () => worker.terminate(),
    idle() {},
  };
});
