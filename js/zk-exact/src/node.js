import { Worker } from 'node:worker_threads';
import { now, parties } from './api.js';

export { ZkExactError } from './engine.js';
export const { openVerifier, openHolder, issue } = parties((receive, fail) => {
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

const TABLES = `
  PRAGMA journal_mode = WAL;
  PRAGMA synchronous = FULL;
  CREATE TABLE IF NOT EXISTS challenge (value BLOB PRIMARY KEY, until INTEGER NOT NULL) WITHOUT ROWID;
  CREATE INDEX IF NOT EXISTS challenge_until ON challenge (until);
  CREATE TABLE IF NOT EXISTS pseudonym (value BLOB PRIMARY KEY) WITHOUT ROWID;
  CREATE TABLE IF NOT EXISTS pruned (id INTEGER PRIMARY KEY CHECK (id = 0), until INTEGER NOT NULL);
  INSERT OR IGNORE INTO pruned VALUES (0, -1);
`;

export async function openReplayStore(path, { clock = now } = {}) {
  const { DatabaseSync } = await import('node:sqlite');
  const db = new DatabaseSync(path, { timeout: 5000 });
  db.exec(TABLES);
  const forget = db.prepare('DELETE FROM challenge WHERE until < ? RETURNING until');
  const mark = db.prepare('UPDATE pruned SET until = max(until, ?)');
  const pruned = db.prepare('SELECT until FROM pruned');
  const used = db.prepare(`
    SELECT 1 FROM challenge WHERE value = ? UNION ALL SELECT 1 FROM pseudonym WHERE value = ?`);
  const addChallenge = db.prepare('INSERT INTO challenge VALUES (?, ?)');
  const addPseudonym = db.prepare('INSERT INTO pseudonym VALUES (?)');
  const outcome = ({ challenge, from, until, pseudonym = null }) => {
    const second = clock();
    for (const row of forget.all(second)) mark.run(row.until);
    // A challenge as old as a forgotten one could have been used, also if the clock went back.
    if (second < from || second > until || until <= pruned.get().until) return 'window';
    if (used.get(challenge, pseudonym)) return 'replay';
    addChallenge.run(challenge, until);
    if (pseudonym) addPseudonym.run(pseudonym);
    return 'accepted';
  };
  return {
    async accept(entry) {
      db.exec('BEGIN IMMEDIATE');
      try {
        const result = outcome(entry);
        db.exec('COMMIT');
        return result;
      } catch (error) {
        db.exec('ROLLBACK');
        throw error;
      }
    },
    close: () => db.close(),
  };
}
