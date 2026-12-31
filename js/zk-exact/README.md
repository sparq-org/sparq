# @sparq-org/zk-exact

Answer a SPARQL query over signed credentials and prove that the answer is right, from Node or a
browser. The proof shows the answer and that a listed issuer signed the data. It does not show the
other claims, who holds the credentials, or which entries of the issuer's list they are. It uses the
[post-quantum exact method](../../crates/sparq-zk-exact/README.md#post-quantum-method), so there is no
trusted setup and no list of permitted queries.

Research grade and **not externally audited**. The zero knowledge of masked WHIR has no published
proof. The package is private and not on npm.

## 🚀 Usage

```sh
cd js/zk-exact
npm run build  # needs Rust, the target wasm32-unknown-unknown and wasm-pack
npm test
```

An issuer signs N-Triples documents in the
[profile of signed tables](../../skills/merkle-credentials/SKILL.md#signed-tables):

```js
import { issue, openHolder, openReplayStore, openVerifier } from '@sparq-org/zk-exact';

const { issuers, credentials } = await issue({ schema: 'LICENCE3', method, seed, documents });
```

A verifier creates a request, keeps it in the session of the person who gets it, and sends the
`carrier`:

```js
const verifier = await openVerifier({ store: await openReplayStore('replay.db') });
session.request = await verifier.request({
  query: `PREFIX schema: <https://schema.org/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
    ASK { ?driver schema:birthDate ?dob . FILTER(?dob <= "2008-12-30"^^xsd:date) }`,
  domain: 'https://shop.example',
  issuers,
  maxResults: 1,
  until: Math.floor(Date.now() / 1000) + 600,
});
send(session.request.carrier);
```

The holder picks the credentials, sees the exact answer and decides:

```js
const holder = await openHolder();
const presentation = await holder.present(carrier, {
  origin, // where the carrier came from
  issuers: myIssuers, // the holder's own knowledge, not the verifier's
  credentials: [credential],
  minRegistry: 1000,
  releaseAt: Math.floor(Date.now() / 1000) + 60,
  consent: ({ request, answer }) => askThePerson(request.query, answer),
});
```

The verifier accepts each request once. `verify` throws for everything that is not accepted:

```js
const { answer, select } = await verifier.verify(session.request, presentation);
```

[`index.d.ts`](index.d.ts) describes every option: pinned issuer lists, holder binding, status
lists, data conditions and pseudonyms.

### Download public issuer keys once

Use trusted application configuration for **both** the HTTPS URL and digest. Never take them
from an incoming request. Serve the raw bytes decoded from `verifier.pinIssuers(...).content`
without reformatting. The pin is the SHA-256 of those bytes in multibase `u` (unpadded base64url
with a leading `u`). Cross-origin servers must allow the page through CORS.

```js
import { openTrustListCache } from '@sparq-org/zk-exact';

const cache = openTrustListCache({ maxBytes: 64 * 1024 });
const trustList = await cache.load(config.url, config.digest, signal);
const request = await verifier.request({ ...template, trustList });
```

Use a template without inline issuers. The optional signal is an AbortSignal. Rotate the trusted
pin when the registry changes. Matching entries have no expiry or automatic freshness check.
This unaudited helper checks byte integrity only. The existing engine still checks the list.

Each cache keeps one in-memory buffer and allows one download at a time. Another miss rejects
with `Busy`. A replacement uses a second buffer until the digest matches, so a failed refresh
keeps the previous entry. Each buffer is bounded by the positive integer `maxBytes` up to the
engine's 128 KiB ceiling. Fetch chunks, digest work space and returned strings are additional.
No holder secrets or persistent storage are involved.

## ✨ Features

- **One worker per party.** Proving does not block the page or the server. `close()` ends the
  worker. If the engine stops, for example without memory, open calls fail with the code `Engine`
  and the next call starts a new worker.
- **Limit concurrent calls on mobile.** Use `await openVerifier({ store, maxPending: 2 })`
  to bound how many calls this verifier sends to its worker at once. A positive safe integer
  sets the limit. Omit it for the original unlimited behavior. Excess calls reject with
  `Busy` before the worker copies their inputs. Wait for an outstanding call to finish before
  retrying. A replay decision still occupies a slot until the final worker reply.
  This limits queued copies per verifier, not input bytes, WebAssembly memory or other workers.
- **One second for every outcome.** `present` settles in the second `releaseAt`, whether the person
  agrees, refuses or does not decide, and whether the credentials fit or not. The verifier then
  learns nothing from the time. Choose the second before you look at the wallet and leave time to
  prove. A computer that sleeps through the second refuses. Send the verifier the same message for
  every refusal.
- **Consent.** Only `true` before that second releases the answer. The code `Refused` is all that
  the holder learns about a failure.
- **Replay store.** `openReplayStore` keeps used challenges and pseudonyms in a SQLite file or in
  IndexedDB. All processes that verify for one domain must share it. For another database, pass an
  object with `accept`, which checks the window and records both values in one durable transaction.
- **A limit on different queries.** Answers add up: a verifier that asks for one age limit after
  another finds the birth date. Open the holder with a record and give `present` a limit:

  ```js
  const record = await openQueryRecord('queries.db');
  const holder = await openHolder({ record });
  holder.present(carrier, { ...options, maxQueries: 3 });
  ```

  Each credential then answers at most that many different queries, whoever asks. The same query
  again is free. A query counts from before the proof, also if it is then refused, because a refusal
  can answer something too. So call `present` only for a request that the person wants to look at:
  `read` shows it first. `record.queries(credential)` lists the earlier ones. This is a rule of the
  holder's own software. The proof does not show it, the specification does not define it, and
  another device or a new version of the claims starts a new count.
- **Anonymity floor.** `minRegistry` is the least number of credentials that each accepted issuer's
  list must have. The issuer states this number, and the proof does not check it.

Vite and webpack 5 bundle the package without settings. Another bundler must support
`new Worker(new URL(…, import.meta.url), { type: 'module' })`. A page with a content security policy
needs `'wasm-unsafe-eval'` in `script-src` and its own origin in `worker-src`.

`npm run test:browser` runs both parties in Chromium and needs Playwright.

## 📚 Limits

The verifier does not learn that the holder left a credential out: the proof covers the credentials
that the holder chose. JavaScript keeps copies of seeds and credentials in memory. To answer a
request with an input commitment, use [Rust](../../crates/sparq-zk-exact/README.md). Requests and
answers are the same bytes in both, and the
[skill](../../skills/zk-answers/SKILL.md#post-quantum-answers-in-javascript) lists the queries and
formats.

## License

MIT.
