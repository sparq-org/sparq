import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Worker } from 'node:worker_threads';
import { once } from 'node:events';
import { registerHooks } from 'node:module';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { DatabaseSync } from 'node:sqlite';
import fixture from './fixtures/authenticated.json' with { type: 'json' };
import { acceptanceStore, initialize, updateIssuer, updateSetup, verifyOnce } from '../examples/acceptance.mjs';

const { request } = fixture;
const { nonce, planHash, verificationKey, policy, digest } = request;
const [{ issuer, publicKey }] = policy.trustMembers;

function registered(t) {
  const db = new DatabaseSync(':memory:');
  t.after(() => db.close());
  initialize(db);
  updateIssuer(db, issuer, 1, publicKey);
  updateSetup(db, planHash, 1, verificationKey);
  return db;
}

test('one receipt per nonce across store instances', t => {
  const db = registered(t);
  assert.equal(acceptanceStore(db, request).consume(nonce), 'fresh');
  assert.equal(acceptanceStore(db, request).consume(nonce), 'alreadyConsumed');
  assert.deepEqual(db.prepare('SELECT * FROM query_acceptance').all().map(row => ({ ...row })),
    [{ nonce, request_digest: digest }]);
});

for (const [kind, update, scope, old] of [
  ['issuer', updateIssuer, issuer, publicKey],
  ['setup', updateSetup, planHash, verificationKey],
]) {
  test(kind + ' rotation, withdrawal and monotone recovery', t => {
    const db = registered(t);
    const pending = acceptanceStore(db, request);
    update(db, scope, 2, 'abcd');
    assert.throws(() => pending.consume(nonce), /inactive/);
    update(db, scope, 3, null);
    assert.throws(() => update(db, scope, 2, old), /stale/);
    assert.throws(() => update(db, scope, 4, old), /UNIQUE/);
    assert.throws(() => pending.consume(nonce), /inactive/);
    assert.equal(db.prepare('SELECT count(*) AS n FROM query_acceptance').get().n, 0);
    update(db, scope, 4, '1234');
    assert.equal(db.isTransaction, false);
  });
}

function databasePath() {
  return join(mkdtempSync(join(tmpdir(), 'query-test-')), 'acceptance.db');
}

test('two verifier connections produce one durable receipt', async () => {
  const path = databasePath();
  const db = new DatabaseSync(path);
  initialize(db);
  updateIssuer(db, issuer, 1, publicKey);
  updateSetup(db, planHash, 1, verificationKey);
  db.close();

  const workers = [1, 2].map(() => new Worker(new URL('./fixtures/accept-worker.mjs', import.meta.url),
    { workerData: { path, request } }));
  await Promise.all(workers.map(worker => once(worker, 'message')));
  const results = workers.map(worker => once(worker, 'message'));
  for (const worker of workers) worker.postMessage('start');
  assert.deepEqual((await Promise.all(results)).flat().sort(), ['alreadyConsumed', 'fresh']);

  const reopened = new DatabaseSync(path);
  try {
    initialize(reopened);
    assert.equal(acceptanceStore(reopened, request).consume(nonce), 'alreadyConsumed');
    assert.equal(reopened.prepare('SELECT count(*) AS n FROM query_acceptance').get().n, 1);
  } finally {
    reopened.close();
  }
});

test('an independent withdrawal persists across reopen and blocks a pending request', t => {
  const path = databasePath();
  const db = new DatabaseSync(path);
  t.after(() => db.close());
  initialize(db);
  updateIssuer(db, issuer, 1, publicKey);
  updateSetup(db, planHash, 1, verificationKey);
  const pending = acceptanceStore(db, request);
  const admin = new DatabaseSync(path);
  updateIssuer(admin, issuer, 2, null);
  admin.close();
  assert.throws(() => pending.consume(nonce), /inactive/);
  const reopened = new DatabaseSync(path);
  t.after(() => reopened.close());
  assert.throws(() => updateIssuer(reopened, issuer, 1, publicKey), /stale/);
  assert.throws(() => updateIssuer(reopened, issuer, 3, publicKey), /UNIQUE/);
  assert.equal(reopened.prepare('SELECT count(*) AS n FROM query_acceptance').get().n, 0);
});

test('all members are checked and a storage error leaves the challenge available', t => {
  const db = registered(t);
  const second = { issuer: 'urn:second', publicKey: '1234' };
  const store = acceptanceStore(db, { ...request,
    policy: { ...policy, trustMembers: [...policy.trustMembers, second] } });
  assert.throws(() => store.consume(nonce), /inactive/);
  updateIssuer(db, second.issuer, 1, second.publicKey);
  db.exec("CREATE TEMP TRIGGER unavailable AFTER INSERT ON query_acceptance BEGIN SELECT RAISE(FAIL, 'offline'); END");
  assert.throws(() => store.consume(nonce), /offline/);
  assert.equal(db.isTransaction, false);
  assert.equal(db.prepare('SELECT count(*) AS n FROM query_acceptance').get().n, 0);
});

test('registration and request configuration errors do not start a transaction', t => {
  const db = registered(t);
  assert.throws(() => updateIssuer(db, issuer, 2, ''), /hex/);
  assert.throws(() => updateSetup(db, planHash, 0, verificationKey), /revision/);
  assert.throws(() => acceptanceStore(db, { ...request, policy: { trustMembers: [] } }), /members/);
  assert.throws(() => acceptanceStore(db, request).consume('00'), /challenge/);
  assert.equal(db.isTransaction, false);
});

test('wrapper passes a single stored snapshot to the verifier and callback (fixture only)', async t => {
  const db = registered(t);
  const adapter = new URL('../examples/acceptance.mjs', import.meta.url).href;
  const hooks = registerHooks({
    resolve(specifier, context, next) {
      if (context.parentURL !== adapter || specifier !== '../index.js') return next(specifier, context);
      const source = `export function verify({ request, presentation, seenNonces }) {
        return [request.digest, presentation.label, seenNonces.consume(request.nonce)];
      }`;
      return { shortCircuit: true, url: 'data:text/javascript,' + encodeURIComponent(source) };
    },
  });
  t.after(() => hooks.deregister());
  const copy = structuredClone(request);
  const result = verifyOnce(db, { request: copy, presentation: { label: 'fixture' } });
  copy.nonce = '00';
  copy.digest = '11';
  assert.deepEqual(await result, [digest, 'fixture', 'fresh']);
  assert.equal(db.prepare('SELECT request_digest FROM query_acceptance').get().request_digest, digest);
});
