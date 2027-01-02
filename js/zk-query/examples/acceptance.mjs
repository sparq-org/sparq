// Research grade, externally unaudited. Use a trusted Node 24 DatabaseSync.
function transaction(db, run) {
  db.exec('BEGIN IMMEDIATE');
  try {
    const result = run();
    db.exec('COMMIT');
    return result;
  } catch (error) {
    if (db.isTransaction) db.exec('ROLLBACK');
    throw error;
  }
}

export function initialize(db) {
  transaction(db, () => db.exec(`
    CREATE TABLE IF NOT EXISTS query_history (
      scope TEXT NOT NULL, revision INTEGER NOT NULL, material TEXT,
      PRIMARY KEY(scope, revision), UNIQUE(scope, material)
    ) STRICT;
    CREATE TABLE IF NOT EXISTS query_acceptance (
      nonce TEXT PRIMARY KEY, request_digest TEXT NOT NULL
    ) STRICT;
  `));
}

function identifier(value) {
  if (typeof value !== 'string' || !value.length) throw new TypeError('missing identifier');
  return value;
}

function hex(value) {
  if (typeof value !== 'string' || !/^(?:[0-9a-f]{2})+$/.test(value)) {
    throw new TypeError('expected lowercase hex');
  }
  return value;
}

const issuerScope = issuer => JSON.stringify(['issuer', identifier(issuer)]);
const setupScope = plan => JSON.stringify(['setup', identifier(plan)]);

function current(db, scope) {
  return db.prepare(`SELECT revision, material FROM query_history
    WHERE scope = ? ORDER BY revision DESC LIMIT 1`).get(scope);
}

// A tombstone keeps the revision floor. History also prevents relabelling
// retired bytes as a later revision within the same scope.
function advance(db, scope, revision, material) {
  if (!Number.isSafeInteger(revision) || revision < 1) throw new RangeError('invalid revision');
  transaction(db, () => {
    if (revision <= (current(db, scope)?.revision ?? 0)) throw new Error('stale revision');
    db.prepare('INSERT INTO query_history VALUES (?, ?, ?)').run(scope, revision, material);
  });
}

export function updateIssuer(db, issuer, revision, publicKey) {
  advance(db, issuerScope(issuer), revision, publicKey === null ? null : hex(publicKey));
}

export function updateSetup(db, planHash, revision, verificationKey) {
  advance(db, setupScope(planHash), revision, verificationKey === null ? null : hex(verificationKey));
}

// Pass the verifier's own stored request. Each member must still be active
// because the hidden signer need not be identified by the presentation.
export function acceptanceStore(db, request) {
  const { policy, nonce, digest, planHash, verificationKey } = request;
  const required = [[setupScope(planHash), hex(verificationKey)]];
  if (!Array.isArray(policy.trustMembers) || !policy.trustMembers.length) {
    throw new Error('missing trust members');
  }
  for (const member of policy.trustMembers) {
    required.push([issuerScope(member.issuer), hex(member.publicKey)]);
  }
  return {
    consume(challenge) {
      if (hex(challenge) !== nonce) throw new Error('unexpected challenge');
      return transaction(db, () => {
        for (const [scope, material] of required) {
          if (current(db, scope)?.material !== material) throw new Error('inactive registration');
        }
        const result = db.prepare(`INSERT INTO query_acceptance VALUES (?, ?)
          ON CONFLICT(nonce) DO NOTHING`).run(challenge, hex(digest));
        return result.changes === 1 ? 'fresh' : 'alreadyConsumed';
      });
    },
  };
}

// Keep the request and the store bound to one snapshot across async verification.
// Import lazily so provisioning does not load the proof backend.
export async function verifyOnce(db, { request, presentation }) {
  const stored = structuredClone(request);
  const seenNonces = acceptanceStore(db, stored);
  const { verify } = await import('../index.js');
  return verify({ request: stored, presentation, seenNonces });
}
