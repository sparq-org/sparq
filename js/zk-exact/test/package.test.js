import { createHash } from 'node:crypto';
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, describe, test } from 'node:test';
import {
  issue,
  openHolder,
  openReplayStore,
  openVerifier,
  openTrustListCache,
  signStatusList,
} from '../src/node.js';
import { BIRTH_DATE, IS_ADULT, ORIGIN, STATUS_URL, licence, now, seed } from './licence.js';

const refused = { name: 'ZkExactError', code: 'Refused' };
const ownerSeed = seed();
const statusList = {
  url: STATUS_URL,
  purposes: ['revocation'],
  list: new Uint8Array([0b0100_0000, 0]),
  bits: 9,
};
const issuerSeed = seed();
const directory = mkdtempSync(join(tmpdir(), 'zk-exact-'));
let store, verifier, holder, issuers, adult, child, bound, revoked;

before(async () => {
  store = await openReplayStore(join(directory, 'replay.db'));
  verifier = await openVerifier({ store });
  holder = await openHolder();
  const owner = await holder.commitment(ownerSeed);
  const issued = await issue({
    schema: 'LICENCE3',
    method: 'urn:key:1',
    seed: issuerSeed,
    documents: [
      licence('adult', '1990-01-01'),
      licence('child', '2020-01-01'),
      licence('bound', '1990-01-01', { owner, statusIndex: 0 }),
      licence('revoked', '1990-01-01', { owner, statusIndex: 1 }),
    ],
  });
  issuers = issued.issuers;
  [adult, child, bound, revoked] = issued.credentials;
});

after(() => {
  verifier?.close();
  holder?.close();
  store?.close();
  rmSync(directory, { recursive: true });
});

const ask = (template) =>
  verifier.request({
    query: IS_ADULT,
    domain: ORIGIN,
    until: now() + 600,
    maxResults: 1,
    ...(template?.trustList ? {} : { issuers }),
    ...template,
  });

/** What the holder does with a request, unless a test says otherwise. */
const present = (request, options) =>
  holder.present(request.carrier, {
    origin: ORIGIN,
    ...(options?.trustList ? {} : { issuers }),
    credentials: [adult],
    minRegistry: 4,
    releaseAt: now() + 6,
    consent: () => true,
    ...options,
  });

describe('one request and its answer', () => {
  test('the verifier learns the answer once, from the request that it kept', async () => {
    const request = JSON.parse(JSON.stringify(await ask()));
    const shown = [];
    const releaseAt = now() + 5;
    const presentation = await present(request, {
      releaseAt,
      consent: async (what) => {
        shown.push(what);
        assert.ok(now() < releaseAt, 'the person decides before the release');
        return true;
      },
    });
    assert.equal(now(), releaseAt);
    assert.equal(shown.length, 1);
    assert.deepEqual(shown[0].answer, { answer: true });
    assert.equal(shown[0].request.query, IS_ADULT);
    assert.equal(shown[0].request.domain, ORIGIN);
    // Neither the person nor the credential occurs in what leaves the holder.
    assert.doesNotMatch(presentation, /1990|urn:driver|urn:vc:/);

    const damaged = presentation.replace(/("proofValue":"u.{5000})(.)/, (_, head, c) =>
      head + (c === 'A' ? 'B' : 'A'),
    );
    assert.notEqual(damaged, presentation);
    await assert.rejects(verifier.verify(request, damaged), { code: 'Proof' });
    assert.deepEqual(await verifier.verify(request, presentation), { answer: true });
    await assert.rejects(verifier.verify(request, presentation), { code: 'Replay' });
    // Another process with the same file knows that the challenge was used.
    const again = await openReplayStore(join(directory, 'replay.db'));
    const other = await openVerifier({ store: again });
    await assert.rejects(other.verify(request, presentation), { code: 'Replay' });
    other.close();
    again.close();
  });

  test('an answer belongs to one request', async () => {
    const [first, second] = [await ask(), await ask()];
    const presentation = await present(first);
    await assert.rejects(verifier.verify(second, presentation), { name: 'ZkExactError' });
    assert.deepEqual(await verifier.verify(first, new TextEncoder().encode(presentation)), {
      answer: true,
    });
  });

  test('a false answer is an answer', async () => {
    const request = await ask();
    const presentation = await present(request, { credentials: [child] });
    assert.deepEqual(await verifier.verify(request, presentation), { answer: false });
  });

  test('a store that fails refuses, and the answer can still be accepted later', async () => {
    const request = await ask();
    const presentation = await present(request);
    for (const accept of [() => Promise.reject(new Error('disk')), () => 'yes', () => {}]) {
      const other = await openVerifier({ store: { accept } });
      await assert.rejects(other.verify(request, presentation), { code: 'Store' });
      other.close();
    }
    assert.deepEqual(await verifier.verify(request, presentation), { answer: true });
  });

  test('a SELECT over two credentials returns every row', async () => {
    const request = await ask({ query: BIRTH_DATE, maxResults: 2, maxCredentials: 2 });
    let shown;
    const presentation = await present(request, {
      credentials: [adult, child],
      releaseAt: now() + 8,
      consent: ({ answer }) => ((shown = answer), true),
    });
    const accepted = await verifier.verify(request, presentation);
    assert.deepEqual(accepted, shown);
    const values = accepted.select.results.bindings.map(({ dob }) => dob.value);
    assert.deepEqual(values.sort(), ['1990-01-01', '2020-01-01']);
  });

  test('both parties can use a pinned list of issuers', async () => {
    const trustList = await verifier.pinIssuers('https://list.example/issuers', issuers);
    const request = await ask({ trustList });
    assert.equal(request.issuers, undefined);
    assert.equal((await holder.read(request.carrier, { trustList })).domain, ORIGIN);
    const presentation = await present(request, { trustList });
    const saved = JSON.parse(JSON.stringify(request));
    assert.deepEqual(await verifier.verify(saved, presentation), { answer: true });
  });

  test('cached issuer keys produce the same pinned request inputs', async (t) => {
    const pinned = await verifier.pinIssuers('https://list.example/issuers', issuers);
    const raw = Buffer.from(pinned.content.slice(1), 'base64url');
    const digest = 'u' + createHash('sha256').update(raw).digest('base64url');
    const fetch = t.mock.method(globalThis, 'fetch', async () => new Response(raw));
    const cache = openTrustListCache({ maxBytes: raw.length });
    assert.deepEqual(await cache.load(pinned.url, digest), pinned);
    const trustList = await cache.load(pinned.url, digest);
    assert.equal(fetch.mock.callCount(), 1);
    const request = await ask({ trustList });
    const presentation = await present(request, { trustList });
    assert.deepEqual(await verifier.verify(request, presentation), { answer: true });
  });

  test('the report names what a query needs, and creating a wrong request fails', async () => {
    const template = { query: IS_ADULT, domain: ORIGIN, until: now() + 60, maxResults: 1, issuers };
    const report = await verifier.explain(template);
    assert.equal(report.firstFailure, null);
    assert.deepEqual(report.conditions, []);
    assert.ok(report.encodedBytes > 0);
    await assert.rejects(ask({ query: 'ASK {' }), { name: 'ZkExactError' });
    await assert.rejects(ask({ checks: { conditions: ['short-iri'] } }), {
      code: 'NeededConditions',
    });
  });
});

describe('the holder', () => {
  test('every refusal comes in the release second', async () => {
    const request = await ask();
    const releaseAt = now() + 10;
    /** `asked` says whether the person saw an answer before the refusal. */
    const refuses = async (asked, options, carrier = request.carrier) => {
      let seen = false;
      const { consent = () => true } = options;
      const watched = (what) => ((seen = true), consent(what));
      await assert.rejects(present({ carrier }, { releaseAt, ...options, consent: watched }), refused);
      assert.equal(now(), releaseAt);
      assert.equal(seen, asked);
    };
    await Promise.all([
      refuses(true, { consent: () => false }),
      refuses(true, { consent: () => 'true' }),
      refuses(true, { consent: () => Promise.reject(new Error('no')) }),
      refuses(true, { consent: () => new Promise(() => {}) }),
      refuses(false, { minRegistry: 5 }),
      refuses(false, { origin: 'https://other.example' }),
      refuses(false, { credentials: [] }),
      refuses(false, { issuers: [] }),
      refuses(false, {}, '{}'),
    ]);
  });

  test('a missed second refuses, also if the person agreed', async () => {
    const releaseAt = now() + 4;
    const consent = () => {
      while (now() <= releaseAt); // the computer was busy or asleep
      return true;
    };
    await assert.rejects(present(await ask(), { releaseAt, consent }), refused);
  });

  test('a release second that is over or outside the window refuses', async () => {
    let asked = false;
    const consent = () => (asked = true);
    const short = await ask({ until: now() + 3 });
    const later = await ask({ from: now() + 100 });
    const early = await ask({ from: now() + 3 });
    await Promise.all([
      assert.rejects(present(short, { releaseAt: now(), consent }), refused),
      assert.rejects(present(short, { releaseAt: now() + 5, consent }), refused),
      assert.rejects(present(later, { releaseAt: now() + 5, consent }), refused),
      assert.rejects(present(early, { releaseAt: now() + 5, consent }), refused),
    ]);
    assert.equal(asked, false);
  });

  test('mistakes in the options are not refusals', async () => {
    const request = await ask();
    for (const wrong of [{ minRegistry: 0 }, { consent: undefined }, { releaseAt: 1.5 }]) {
      await assert.rejects(present(request, wrong), TypeError);
    }
  });

  test('reading checks the request against the issuers that the holder knows', async () => {
    const request = await ask();
    const seen = await holder.read(request.carrier, { issuers });
    assert.equal(seen.query, IS_ADULT);
    assert.equal(seen.until - seen.from, 600);
    assert.equal(seen.document.maxResultSize, 1);
    const other = await issue({
      schema: 'LICENCE3',
      method: 'urn:key:1',
      seed: seed(),
      documents: [licence('adult', '1990-01-01')],
    });
    await assert.rejects(holder.read(request.carrier, { issuers: other.issuers }), refused);
    const changed = request.carrier.replace('{', '{"note":"more",');
    await assert.rejects(holder.read(changed, { issuers }), refused);
  });
});

describe('further checks', () => {
  test('holder binding and status need the key and an unrevoked entry', async () => {
    const accepted = [await verifier.statusDigest(statusList)];
    const request = await ask({
      checks: { holderBinding: [], status: { accepted, allowMissing: false } },
    });
    const mine = { holderSecrets: [ownerSeed], statusLists: [statusList], releaseAt: now() + 8 };
    const [presentation] = await Promise.all([
      present(request, { ...mine, credentials: [bound] }),
      assert.rejects(present(request, { ...mine, credentials: [revoked] }), refused),
      assert.rejects(present(request, { ...mine, credentials: [adult] }), refused),
      assert.rejects(
        present(request, { ...mine, credentials: [bound], holderSecrets: [seed()] }),
        refused,
      ),
      assert.rejects(
        present(request, { ...mine, credentials: [bound], statusLists: [] }),
        refused,
      ),
    ]);
    assert.deepEqual(await verifier.verify(request, presentation), { answer: true });
  });

  test('a verifier can rely on a status list that the issuer signed', async () => {
    const long = { ...statusList, list: new Uint8Array(1 << 14), bits: 1 << 17 };
    long.list.set(statusList.list);
    const signing = { ...long, issuers, seed: issuerSeed, asOf: now(), expires: now() + 700 };
    const summary = await signStatusList(signing);
    await assert.rejects(signStatusList({ ...signing, seed: seed() }), { code: 'Issuer' });
    await assert.rejects(signStatusList({ ...signing, ...statusList }), { code: 'Credential' });

    const checks = { signedStatus: { maxAgeSeconds: 650, lists: [{ issuer: 0, summary }] } };
    const request = await ask({ checks });
    const forged = summary.replace(/"asOf":(\d+)/, (_, second) => `"asOf":${second - 1}`);
    assert.notEqual(forged, summary);
    checks.signedStatus.lists[0].summary = forged;
    await assert.rejects(ask({ checks }), { code: 'Issuer' });

    const mine = { statusLists: [long], releaseAt: now() + 12 };
    const [presentation] = await Promise.all([
      present(request, { ...mine, credentials: [bound] }),
      assert.rejects(present(request, { ...mine, credentials: [revoked] }), refused),
    ]);
    assert.deepEqual(await verifier.verify(request, presentation), { answer: true });
  });

  test('conditions on the data need permission', async () => {
    const issued = await issue({
      schema: 'NUMERIC4',
      method: 'urn:key:1',
      seed: seed(),
      documents: [licence('payer', '1990-01-01', { amount: 5 })],
    });
    const template = {
      query: 'SELECT ?s { ?s <urn:payments:amount> ?x } ORDER BY ?s LIMIT 1',
      issuers: issued.issuers,
      maxCredentials: 2,
    };
    const { conditions } = await verifier.explain({
      domain: ORIGIN,
      until: now() + 60,
      maxResults: 1,
      ...template,
    });
    assert.deepEqual(conditions, ['short-iri']);
    const request = await ask({ ...template, checks: { conditions } });
    const releaseAt = now() + 15;
    const mine = { ...issued, minRegistry: 1, releaseAt };
    const [presentation] = await Promise.all([
      present(request, { ...mine, allowConditions: true }),
      assert.rejects(present(request, mine), refused),
    ]);
    const accepted = await verifier.verify(request, presentation);
    assert.deepEqual(accepted.conditions, conditions);
    assert.equal(accepted.select.results.bindings[0].s.value, 'urn:driver:payer');
  });

  test('a pseudonym needs permission and is used up', async () => {
    const pseudonym = { label: 'one-visit-per-person', uses: 2 };
    const mine = { credentials: [bound], holderSecrets: [ownerSeed] };
    const answers = [];
    const visit = async (options) => {
      const request = await ask({ checks: { pseudonym } });
      const presentation = await present(request, { ...mine, releaseAt: now() + 5, ...options });
      answers.push(await verifier.verify(request, presentation));
    };
    await Promise.all([
      assert.rejects(visit({}), refused),
      assert.rejects(visit({ pseudonymUse: 2 }), refused),
      visit({ pseudonymUse: 0, releaseAt: now() + 10 }),
    ]);
    await assert.rejects(visit({ pseudonymUse: 0 }), { code: 'Replay' });
    await visit({
      pseudonymUse: 1,
      consent: ({ request, answer }) =>
        request.pseudonym.label === pseudonym.label && typeof answer.pseudonym === 'string',
    });
    const [first, second] = answers.map((answer) => answer.pseudonym);
    assert.match(first, /^u.{43}$/);
    assert.notEqual(first, second);
  });
});
