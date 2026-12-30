# sparq-zk-exact-wasm

Research grade and externally unaudited. This `publish = false` crate exposes the
[post-quantum exact method](../sparq-zk-exact/README.md#post-quantum-method) to browsers
and Node. A verifier creates a request and verifies one answer to it. A holder reads the
request and proves the answer. Both compile the circuit locally. The package
[`js/zk-exact`](../../js/zk-exact/README.md) adds the worker, the clock and the replay store.
The zero knowledge of masked WHIR has no published proof.

## 🚀 Usage

```sh
cargo build --release --target wasm32-unknown-unknown -p sparq-zk-exact-wasm
wasm-bindgen --target nodejs --out-dir pkg \
  "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/sparq_zk_exact_wasm.wasm"
```

The verifier saves its own request, issuer JSON and 32-byte session before sending
the carrier. Preview the same template with `JSON.parse(explainTemplate(JSON.stringify(template)))`.
Check `firstFailure` and use `encodedBytes` to budget for the presentation.

```js
const request = VerifierRequest.create(JSON.stringify(template), session); // 32 bytes
save({ carrier: request.carrier(), issuers, session });
// later, possibly in another process
const saved = load();
const verifier = VerifierRequest.restore(saved.carrier, saved.issuers, saved.session);
const accepted = JSON.parse(await verifier.verify(presentation, domain, acceptOnce));
```

Credit only `accepted.session`. The result includes `answer` and, for SELECT or
CONSTRUCT, `select` or `graph`. The holder resolves current issuers independently,
authenticates the origin and picks a public second for the reply.

```js
const request = HolderRequest.read(carrier, myIssuers);
const wallet = new Wallet();
const index = wallet.importCredential(credential, registration);
wallet.addHolderSecret(seed); // only if the credential is holder bound
let presentation;
try {
  presentation = request.present(
    origin, wallet, new Uint32Array([index]), minRegistry, at, clock,
    (answer) => approve(JSON.parse(answer)));
} finally {
  wallet.free();
  request.free();
  forgetKeys();
}
```

Tests run on both targets. The runner must match the pinned `wasm-bindgen` version.
```sh
cargo test --release -p sparq-zk-exact-wasm
(cd crates/sparq-zk-exact-wasm && wasm-pack test --node --release)
```

`examples/cross.rs` describes the check of native proofs on wasm32 and the reverse. It
also writes the input of `tests/js`, which runs both parties in plain JavaScript:

```sh
mkdir -p DIR
cargo run --release -p sparq-zk-exact-wasm --example cross -- write DIR
wasm-bindgen --target web --out-dir crates/sparq-zk-exact-wasm/tests/js/pkg \
  "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/sparq_zk_exact_wasm.wasm"
node crates/sparq-zk-exact-wasm/tests/js/node.mjs DIR
node crates/sparq-zk-exact-wasm/tests/js/browser.mjs DIR # needs Playwright
```

## ✨ Features

- **Verifier state.** `restore` reads the verifier's own saved request again and checks
  every field. Use your own store. Accepting a returned carrier lets the holder
  choose the query and challenge. Restoration requires the same derived key.
- **Replay refusal.** `acceptOnce(challenge, from, until)` must be one durable, atomic
  transaction that checks the current second against the window and records the challenge.
  It returns `"accepted"`, `"replay"` or `"window"`, or a promise of one. Any other value
  or an exception refuses. It runs last, and the answer appears only after acceptance. All
  verifier instances must share the store, and an entry must outlive its window.
- **Release time.** Start inside the inclusive request window and choose a later
  second `at` within it. A missed deadline can reveal timing information.
  `clock.now()` gives whole UTC seconds and `clock.waitUntil(second)` must block until that
  second. In Node or a cross-origin isolated worker, use `Atomics.wait` on shared memory.
  Elsewhere, loop. Leave time to compile the query and prove. A missed second refuses.
- **Consent.** The callback sees the exact answer after proving. It is synchronous, and
  only `true` releases the presentation. Show the request to the person before proving.
- **Anonymity floor.** `minRegistry` is required, and zero refuses. The count in a root is
  the issuer's claim. Every listed root must meet the floor.
- **Errors.** Holder operations on a request report only `Refused`. The verifier's error
  names are local diagnostics: answer the holder with one refusal for all of them.
- **Status and holder binding.** `addStatusSnapshot`, `statusSnapshotDigest` and
  `holderMultikey` supply the inputs of those checks. `pinIssuers`, `restorePinned` and
  `readPinned` handle compact trust lists. Pass raw list bytes to both readers and
  multibase `u` text in `trustList.content`. Use Rust to present against an input
  commitment. JavaScript can verify that presentation.
- **Signed lists, conditions and pseudonyms.** The template names them in `checks` as
  `signedStatus`, `conditions` and `pseudonym`. The issuer signs a list in Rust with
  `Snapshot::sign_registry`, and the holder adds the whole list with `addStatusSnapshot`.
  By default the holder refuses conditions and pseudonyms. The last argument of `present`
  allows them: `{ allowConditions: true, chooseUse: (domain, label, uses) => index }`.
  For pseudonyms the verifier passes `acceptPseudonym(challenge, from, until, pseudonym)`
  as the last argument of `verify`. It must record both values in one transaction, and only
  if both are new. `verify` and the consent callback show `conditions` and `pseudonym`.

Work blocks the calling thread, so use a worker in a browser. After a trap, load a new instance.
Keep JavaScript copies of seeds and credentials private.

## 📚 Contract

Requests and presentations are the carriers of `sparq-zk-exact`, byte for byte. The module
[`wire`](src/wire.rs) defines the JSON of templates, issuers, credentials and registrations.
Rust issuers write the last two with `wire::encode_credential` and `wire::encode_registration`.
In JavaScript, `JSON.parse(issueCredentials("LICENCE3", method, seed, documents))` signs
N-Triples documents with a 32-byte secret seed and lists them in one new registry. It returns
`issuers` and, per document, `credentials[i].credential` and `.registration`. See the
[skill](../../skills/zk-answers/SKILL.md#post-quantum-answers-in-javascript).

## License

MIT.
