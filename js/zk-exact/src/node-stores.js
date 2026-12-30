// The durable stores in SQLite.
import { credentialKey, now } from './api.js';

async function open(path, tables) {
  const { DatabaseSync } = await import('node:sqlite');
  const db = new DatabaseSync(path, { timeout: 5000 });
  db.exec(`PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; ${tables}`);
  return db;
}

/** Run `work` with the write lock of the file, so that no other process changes it meanwhile. */
function atomic(db, work) {
  db.exec('BEGIN IMMEDIATE');
  try {
    const result = work();
    db.exec('COMMIT');
    return result;
  } catch (error) {
    db.exec('ROLLBACK');
    throw error;
  }
}

export async function openReplayStore(path, { clock = now } = {}) {
  const db = await open(
    path,
    `CREATE TABLE IF NOT EXISTS challenge (value BLOB PRIMARY KEY, until INTEGER NOT NULL) WITHOUT ROWID;
     CREATE INDEX IF NOT EXISTS challenge_until ON challenge (until);
     CREATE TABLE IF NOT EXISTS pseudonym (value BLOB PRIMARY KEY) WITHOUT ROWID;
     CREATE TABLE IF NOT EXISTS pruned (id INTEGER PRIMARY KEY CHECK (id = 0), until INTEGER NOT NULL);
     INSERT OR IGNORE INTO pruned VALUES (0, -1);`,
  );
  const forget = db.prepare('DELETE FROM challenge WHERE until < ? RETURNING until');
  const mark = db.prepare('UPDATE pruned SET until = max(until, ?)');
  const pruned = db.prepare('SELECT until FROM pruned');
  const used = db.prepare(
    'SELECT 1 FROM challenge WHERE value = ? UNION ALL SELECT 1 FROM pseudonym WHERE value = ?',
  );
  const addChallenge = db.prepare('INSERT INTO challenge VALUES (?, ?)');
  const addPseudonym = db.prepare('INSERT INTO pseudonym VALUES (?)');
  return {
    accept: async ({ challenge, from, until, pseudonym = null }) =>
      atomic(db, () => {
        const second = clock();
        for (const row of forget.all(second)) mark.run(row.until);
        // A challenge as old as a forgotten one could have been used, also if the clock went back.
        if (second < from || second > until || until <= pruned.get().until) return 'window';
        if (used.get(challenge, pseudonym)) return 'replay';
        addChallenge.run(challenge, until);
        if (pseudonym) addPseudonym.run(pseudonym);
        return 'accepted';
      }),
    close: () => void (db.isOpen && db.close()),
  };
}

export async function openQueryRecord(path) {
  const db = await open(
    path,
    `CREATE TABLE IF NOT EXISTS query (
       credential TEXT, id TEXT, query TEXT NOT NULL, second INTEGER NOT NULL,
       PRIMARY KEY (credential, id)
     ) WITHOUT ROWID;`,
  );
  const known = db.prepare('SELECT 1 FROM query WHERE credential = ? AND id = ?');
  const count = db.prepare('SELECT count(*) AS queries FROM query WHERE credential = ?');
  const add = db.prepare('INSERT INTO query VALUES (?, ?, ?, ?)');
  const list = db.prepare('SELECT query, second FROM query WHERE credential = ? ORDER BY second');
  return {
    admit: async ({ credentials, id, query, maxQueries }) =>
      atomic(db, () => {
        const isNew = credentials.filter((credential) => !known.get(credential, id));
        if (isNew.some((credential) => count.get(credential).queries >= maxQueries)) return false;
        for (const credential of isNew) add.run(credential, id, query, now());
        return true;
      }),
    queries: async (credential) =>
      list.all(await credentialKey(credential)).map((row) => ({ ...row })),
    close: () => void (db.isOpen && db.close()),
  };
}
