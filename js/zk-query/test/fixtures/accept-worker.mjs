import { parentPort, workerData } from 'node:worker_threads';
import { DatabaseSync } from 'node:sqlite';
import { acceptanceStore } from '../../examples/acceptance.mjs';

const { path, request } = workerData;
const db = new DatabaseSync(path, { timeout: 5000 });
const store = acceptanceStore(db, request);
parentPort.once('message', () => {
  const result = store.consume(request.nonce);
  db.close();
  parentPort.postMessage(result);
});
parentPort.postMessage('ready');
