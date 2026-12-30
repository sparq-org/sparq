// The holder's limit on different queries about one credential.
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, test } from 'node:test';
import { issue, openHolder, openQueryRecord, openReplayStore, openVerifier } from '../src/node.js';
import { BIRTH_DATE, IS_ADULT, licence, now, seed } from './licence.js';
import { recordRules } from './store-rules.js';

const refused = { code: 'Refused' };
const directory = mkdtempSync(join(tmpdir(), 'zk-exact-record-'));
const documents = [
  licence('adult', '1990-01-01'),
  licence('child', '2020-01-01'),
  licence('third', '1980-01-01'),
];
const IS_OLDER = IS_ADULT.replace('2008', '1998');
let files = 0;
let store, verifier, issuers, adult, child, third;

const sign = () => issue({ schema: 'LICENCE3', method: 'urn:key:1', seed: seed(), documents });

before(async () => {
  store = await openReplayStore(join(directory, 'replay.db'));
  verifier = await openVerifier({ store });
  ({ issuers, credentials: [adult, child, third] } = await sign());
});

after(() => {
  verifier?.close();
  store?.close();
  rmSync(directory, { recursive: true });
});

const ask = (query, template) =>
  verifier.request({
    query,
    domain: 'https://one.example',
    until: now() + 600,
    maxResults: 1,
    issuers,
    ...template,
  });

/** A holder with a record of its own, and `answers`, which says what `present` released. */
async function wallet(t, path = join(directory, `${files++}.db`)) {
  const record = await openQueryRecord(path);
  const holder = await openHolder({ record });
  const close = () => {
    holder.close();
    record.close();
  };
  t.after(close);
  const answers = (requests, options) => {
    const releaseAt = now() + 8;
    return Promise.all(
      requests.map(async (request) => {
        const presentation = holder.present(request.carrier, {
          origin: request.domain,
          issuers: request.issuers,
          credentials: [adult],
          minRegistry: 2,
          maxQueries: 1,
          releaseAt,
          consent: () => true,
          ...options,
        });
        try {
          return (await verifier.verify(request, await presentation)).answer;
        } catch (error) {
          assert.equal(error.code, 'Refused');
          assert.equal(now(), releaseAt);
          return 'Refused';
        }
      }),
    );
  };
  return { answers, record, close, path };
}

test('related queries of several verifiers get one answer, also after a restart', async (t) => {
  const first = await wallet(t);
  const domain = 'https://two.example';
  const requests = [await ask(IS_ADULT), await ask(IS_OLDER, { domain }), await ask(BIRTH_DATE)];
  const answers = await first.answers(requests);
  assert.deepEqual(answers.sort(), ['Refused', 'Refused', true]);
  const [{ query, second }, ...others] = await first.record.queries(adult);
  assert.equal(others.length, 0);
  assert.ok(second <= now() && second > now() - 60);
  first.close();

  // The same query has the same answer, so it is free for everyone. Other queries stay refused.
  const again = await wallet(t, first.path);
  const other = requests.find((request) => !request.carrier.includes(JSON.stringify(query)));
  const same = await ask(query, { domain });
  assert.deepEqual(await again.answers([same, other]), [true, 'Refused']);
  // The person can allow one more.
  assert.deepEqual(await again.answers([other], { maxQueries: 2 }), [true]);
  assert.equal((await again.record.queries(adult)).length, 2);
});

test('the limit follows the claims, not the signature, and other credentials keep theirs', async (t) => {
  const { answers, record } = await wallet(t);
  const wide = await ask(IS_ADULT, { maxCredentials: 2 });
  assert.deepEqual(await answers([wide]), [true]);
  const renewed = await sign();
  const later = await ask(IS_OLDER, { issuers: renewed.issuers });
  const [forAdult, forChild, forBoth] = await Promise.all([
    answers([later], { credentials: [renewed.credentials[0]] }),
    answers([await ask(IS_OLDER)], { credentials: [child] }),
    // The same request about more credentials is another query.
    answers([wide], { credentials: [adult, third] }),
  ]);
  assert.deepEqual(forAdult, ['Refused']);
  assert.deepEqual(forChild, [false]);
  assert.deepEqual(forBoth, ['Refused']);
  assert.equal((await record.queries(renewed.credentials[0])).length, 1);
  assert.equal((await record.queries(child)).length, 1);
  assert.equal((await record.queries(third)).length, 0);
});

test('a query counts from before the proof, unless it came from another origin', async (t) => {
  const { answers, record } = await wallet(t);
  const request = await ask(IS_ADULT);
  assert.deepEqual(await answers([request], { origin: 'https://two.example' }), ['Refused']);
  assert.deepEqual(await record.queries(adult), []);
  // Two rows do not fit. This refusal depends on the wallet, so it counts.
  const short = await ask(BIRTH_DATE, { maxCredentials: 2 });
  assert.deepEqual(await answers([short], { credentials: [adult, child] }), ['Refused']);
  assert.equal((await record.queries(adult)).length, 1);
  // Room for more rows is another query.
  const long = await ask(BIRTH_DATE, { maxCredentials: 2, maxResults: 2 });
  assert.deepEqual(await answers([long], { credentials: [adult, child] }), ['Refused']);
  assert.deepEqual(await answers([long], { credentials: [adult, child], maxQueries: 2 }), [true]);
});

test('a holder with a record needs a limit and a record that works', async () => {
  const request = await ask(IS_ADULT);
  let asked = false;
  for (const admit of [() => Promise.reject(new Error('disk')), () => 'yes', () => false]) {
    const holder = await openHolder({ record: { admit } });
    const present = (maxQueries) =>
      holder.present(request.carrier, {
        origin: request.domain,
        issuers,
        credentials: [adult],
        minRegistry: 2,
        maxQueries,
        releaseAt: now() + 4,
        consent: () => (asked = true),
      });
    await assert.rejects(present(undefined), TypeError);
    await assert.rejects(present(0), TypeError);
    await assert.rejects(present(1), refused);
    holder.close();
  }
  assert.equal(asked, false);
});

test('the SQLite record keeps its rules', () =>
  recordRules(openQueryRecord, () => join(directory, `${files++}.db`), assert.equal));
