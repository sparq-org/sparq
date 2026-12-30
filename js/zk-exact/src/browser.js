import { now, parties } from './api.js';
import { encode } from './text.js';

export { ZkExactError } from './engine.js';
export const { openVerifier, openHolder, issue } = parties((receive, fail) => {
  const worker = new Worker(new URL('./browser-worker.js', import.meta.url), { type: 'module' });
  worker.onmessage = ({ data }) => receive(data);
  worker.onerror = ({ message }) => fail(message ?? 'the worker did not load');
  return {
    post: (message) => worker.postMessage(message),
    stop: () => worker.terminate(),
    idle() {},
  };
});

/** The result of an IndexedDB request. Waiting for it keeps its transaction open. */
const done = (request) =>
  new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });

export async function openReplayStore(name, { clock = now } = {}) {
  const opening = indexedDB.open(name, 1);
  opening.onupgradeneeded = () => {
    const db = opening.result;
    db.createObjectStore('challenge').createIndex('until', 'until');
    db.createObjectStore('pseudonym');
    db.createObjectStore('pruned');
  };
  const db = await done(opening);
  const outcome = async (stores, { challenge, from, until, pseudonym }) => {
    const second = clock();
    const old = IDBKeyRange.upperBound(second, true);
    const index = stores.challenge.index('until');
    // The last of the expired challenges stands for all of them.
    const last = (await done(index.openCursor(old, 'prev')))?.value.until;
    if (last !== undefined) {
      const latest = (await done(stores.pruned.get('until'))) ?? -1;
      stores.pruned.put(Math.max(latest, last), 'until');
      for (const key of await done(index.getAllKeys(old))) stores.challenge.delete(key);
    }
    // A challenge as old as a forgotten one could have been used, also if the clock went back.
    const pruned = (await done(stores.pruned.get('until'))) ?? -1;
    if (second < from || second > until || until <= pruned) return 'window';
    const key = encode(challenge);
    const alias = pseudonym && encode(pseudonym);
    if (await done(stores.challenge.getKey(key))) return 'replay';
    if (alias && (await done(stores.pseudonym.getKey(alias)))) return 'replay';
    stores.challenge.put({ until }, key);
    if (alias) stores.pseudonym.put(true, alias);
    return 'accepted';
  };
  return {
    async accept(entry) {
      const names = ['challenge', 'pseudonym', 'pruned'];
      const transaction = db.transaction(names, 'readwrite', { durability: 'strict' });
      const complete = new Promise((resolve, reject) => {
        transaction.oncomplete = resolve;
        transaction.onabort = () => reject(transaction.error ?? new Error('aborted'));
      });
      const stores = Object.fromEntries(names.map((name) => [name, transaction.objectStore(name)]));
      const [result] = await Promise.all([outcome(stores, entry), complete]);
      return result;
    },
    close: () => db.close(),
  };
}
