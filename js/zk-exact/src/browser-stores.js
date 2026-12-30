// The durable stores in IndexedDB. A transaction that writes excludes every other tab.
import { credentialKey, now } from './api.js';
import { encode } from './text.js';

/** The result of a request. Waiting for it keeps its transaction open. */
const done = (request) =>
  new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });

function open(name, create) {
  const opening = indexedDB.open(name, 1);
  opening.onupgradeneeded = () => create(opening.result);
  return done(opening);
}

/** Run `work` on every table in one transaction. The result comes once it is on the disk. */
async function atomic(db, work) {
  const names = [...db.objectStoreNames];
  const transaction = db.transaction(names, 'readwrite', { durability: 'strict' });
  const complete = new Promise((resolve, reject) => {
    transaction.oncomplete = resolve;
    transaction.onabort = () => reject(transaction.error ?? new Error('aborted'));
  });
  const tables = Object.fromEntries(names.map((name) => [name, transaction.objectStore(name)]));
  const [result] = await Promise.all([work(tables), complete]);
  return result;
}

export async function openReplayStore(name, { clock = now } = {}) {
  const db = await open(name, (created) => {
    created.createObjectStore('challenge').createIndex('until', 'until');
    created.createObjectStore('pseudonym');
    created.createObjectStore('pruned');
  });
  return {
    accept: ({ challenge, from, until, pseudonym }) =>
      atomic(db, async (tables) => {
        const second = clock();
        const old = IDBKeyRange.upperBound(second, true);
        const index = tables.challenge.index('until');
        let pruned = (await done(tables.pruned.get('until'))) ?? -1;
        const last = await done(index.openCursor(old, 'prev'));
        if (last) {
          pruned = Math.max(pruned, last.value.until);
          tables.pruned.put(pruned, 'until');
          for (const key of await done(index.getAllKeys(old))) tables.challenge.delete(key);
        }
        // A challenge as old as a forgotten one could have been used, also if the clock went back.
        if (second < from || second > until || until <= pruned) return 'window';
        const key = encode(challenge);
        const alias = pseudonym && encode(pseudonym);
        if (await done(tables.challenge.getKey(key))) return 'replay';
        if (alias && (await done(tables.pseudonym.getKey(alias)))) return 'replay';
        tables.challenge.put({ until }, key);
        if (alias) tables.pseudonym.put(true, alias);
        return 'accepted';
      }),
    close: () => db.close(),
  };
}

export async function openQueryRecord(name) {
  const db = await open(name, (created) => {
    const table = created.createObjectStore('query', { keyPath: ['credential', 'id'] });
    table.createIndex('second', ['credential', 'second']);
  });
  /** Every row of one credential, by time. */
  const rows = (credential) => IDBKeyRange.bound([credential], [credential, []]);
  return {
    admit: ({ credentials, id, query, maxQueries }) =>
      atomic(db, async ({ query: table }) => {
        const isNew = [];
        for (const credential of credentials) {
          if (await done(table.getKey([credential, id]))) continue;
          if ((await done(table.count(rows(credential)))) >= maxQueries) return false;
          isNew.push(credential);
        }
        for (const credential of isNew) table.put({ credential, id, query, second: now() });
        return true;
      }),
    async queries(credential) {
      const key = await credentialKey(credential);
      const index = db.transaction('query').objectStore('query').index('second');
      return (await done(index.getAll(rows(key)))).map(({ query, second }) => ({ query, second }));
    },
    close: () => db.close(),
  };
}
