import { test } from 'node:test';
import assert from 'node:assert/strict';
import { DatabaseSync } from 'node:sqlite';
import fixture from './fixtures/authenticated.json' with { type: 'json' };
import { acceptanceStore, initialize, updateIssuer, updateSetup } from '../examples/acceptance.mjs';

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
