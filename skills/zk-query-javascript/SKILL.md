---
name: zk-query-javascript
description: Build requests, issue Merkle-suite credentials and verify bounded authenticated query proofs from Node; holder proving uses a pinned local native toolchain with an optional WebAssembly backend.
---

# Authenticated query proofs from Node

Use `@sparq-org/zk-query` for the catalogue-backed query method. Research grade,
not externally audited. It proves exact answers over every quad of each presented
signed root. This is closed-world completeness; absent an agreed commitment, the
holder chooses which roots to present. Repeated answers may disclose more.

```js
import { request, prove, verify } from '@sparq-org/zk-query';
const stored = request({ query, policy, nonce });
const { presentation, result } = await prove({ request: stored, credentials });
const checked = await verify({ request: stored, presentation, seenNonces });
if (!checked.verified) throw new Error(checked.reason);
```

Use `verify` on the full RDF result. For eligible catalogue plans it
recomputes projected bindings, checks unsliced order on disclosed keys
and checks terminal DISTINCT uniqueness before accepting a proof.
The `released-bindings` example combines these checks. Its constant filter
is folded at plan time. Issue a fresh request for the updated catalogue key.
Hidden inputs, removed rows and sliced results still require circuit checks.

Keep the verifier's own stored request. Its query, audience, bounds, challenge,
issuer set and key are authoritative. Do not substitute presentation metadata.
Missing catalogue plans and mismatched keys refuse. Request constants remain
public parameters, while capacities select a compiled shape.
A plan hash identifies a query shape, and a release can compile the same shape to
a different circuit. A program is identified by its plan hash together with the
pinned digests of its ACIR and verification key. Never store or look up a key by
plan hash alone. The package checks each file against its catalogue digest, and
`verify` accepts the key in the stored request only if this release pins it to
that request's plan hash.
The expression circuit update replaces every catalogue verification key.
The recycled-content MIN, SUM and HAVING plans also have new hashes.
Finish outstanding requests with the issuing package version or issue fresh requests
after upgrading, even for the one-row authenticated smoke profile.

Set `policy.signatureMode` to `'revealed'` when creating the stored request to
disclose each credential's issuer Schnorr signature, signed digest word, signer
public key and verification method. These appear in credential-slot order in
`presentation.revealedSignatures`, with the securing mechanism and cryptosuite,
and link presentations of the same credential. The verifier selects the
`trustMembers` entry by verification method, refuses a record that disagrees
with it and checks the signatures. The proof checks that each slot's opening has
that message, key, method and issuer. The default `'hidden'`
keeps the issuer signature and per-slot signer key as private witnesses.
The circuit computes the signed digest and checks the signature. Both modes
keep credential openings, presentation salts and query traces private. The stored request
binds the mode to its digest and both modes use the same catalogue key.
The verification report lists the authorized roster in both modes. The revealed
presentation identifies the actual signer in each credential slot. The released
answer or roster can identify the signer even when hidden mode omits the disclosures.
Public inputs also carry the digest of the canonical result, so upgrade holder
and verifier together. SELECT rows arrive in canonical order: by the query's
ORDER BY keys, then by term. Blank nodes are labelled from `b0`,
not necessarily in the order of the presented rows.
A disclosure list larger than `policy.bounds.credentials` receives a `revealed credential count`
capacity refusal before verification.

The native prover runs on the holder's machine as child processes, offline.
Set `SPARQ_NARGO` and `SPARQ_BB`, or pass
`backend: { type: 'native', nargoPath, bbPath }`; environment defaults are absent.
The supported native platforms are `linux-x64`, `darwin-arm64` (Apple Silicon)
and `darwin-x64` (Intel macOS), selected by Node's `process.platform` and
`process.arch`. Other platforms refuse with
`ProverRefusal: native platform has no binary pin`.
The package requires nargo `1.0.0-beta.21` and bb `5.0.0-nightly.20260324`, with
the platform's pinned executable SHA-256. Download and extract the official
release archives listed in the [package README](../../js/zk-query/README.md#prover-backends-and-catalogue),
then supply the `nargo` and `bb` paths. Pins hash executables, not archives.
It copies binaries and witness material into private temporary directories and
removes them afterwards. It does not send credentials to a proving service.
`backend: 'wasm'` is opt-in and refuses entries outside its supported catalogue.
Measured authenticated entries admit it and run the same proof and refusal
contracts in the live suite, including queries spanning credentials. Native
remains the default. The `target-*` Solid App Suite entries are catalogued with full
envelopes (holder binding on insurance and trial) and prove natively only.
The WebAssembly prover is bounded at a dyadic circuit size of 2^21 and refuses
larger programs up front; compiler key agreement is claimed up to that bound.

`issuerKeygen()` uses system randomness and accepts no seed. Keep its opaque
`secretKeyHex` private. `testIssuerKeygen(seedHex)` is deterministic and test-only.
`issue({ issuer, graphNQuads, status })` draws a fresh salt;
`testIssue({ issuer, graphNQuads, status, seedHex })` accepts only test issuers and
uses the suite's deterministic entry point. N-Quads is the issuance input.
`status` is required and is `{ proofConfigNQuads }`, the complete suite proof
configuration: on one blank node, the `DataIntegrityProof` type, the cryptosuite typed
`cryptosuiteString`, the `assertionMethod` purpose, the verification method IRI and
optionally `dcterms:created` as an `xsd:dateTime` with a time zone. Issuance and
proving refuse any other statement. The [package README](../../js/zk-query/README.md) lists the exact lines.
It does not enable status enforcement; `acceptedSnapshots` does.

Policy requires `bounds`, `trustedIssuers`, `trustMembers` and `audience`.
Each trust member is `{ issuer, verificationMethod, publicKey }`; its key set
must equal `trustedIssuers`. Rust derives its canonical authorization root and
membership paths. Supply a default graph with one VerifiableCredential root,
one issuer IRI and at least one `cred:credentialSubject` on that root. Omit
`vcq:verifiedIssuer` throughout. Allow at least three quads plus the claims in
each slot. Name the authorized verification method in the proof configuration.
Issuance preserves the supplied graph.
Pass credentials in presentation order. In either signature mode, repeating
the same issuer IRI and canonical quads causes `CREDENTIAL_NOT_ADMITTED_ERROR`,
even if the issuer changes the tree salt or signing key.
In FILTER, membership and released bindings, values of two kinds compare
unequal, such as a string and a number. Ordering them is an expression error, and
so is ordering two language-tagged strings. Comparing two distinct literals is an
expression error if either one is ill-typed, has an unsupported datatype or is an
`xsd:string` with U+0000, U+FFFE or U+FFFF. A date or dateTime without a timezone
counts as UTC. Invalid literals and language-tagged strings have no effective
boolean value.
Default graph patterns read the merged credential claims. In issuer-scoped
queries, join the credential graph label to an assertion in the reserved graph.

```sparql
PREFIX vcq: <https://w3id.org/sparq/vcq#>
SELECT ?s WHERE {
  GRAPH ?g { ?s <urn:claim> ?o }
  GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer <urn:issuer> }
}
```

`GRAPH ?g` ranges over each credential graph and `vcq:verifiedIssuers`. The Node
package accepts catalogued plan shapes. For EXISTS and NOT EXISTS, the compiler
applies captured bindings before subquery projection and on both sides of OPTIONAL.
Unordered slices inside these bodies require a cardinality-only consumer.
The compiler refuses slices and SAMPLE/MIN/MAX that can choose a binding
captured by FILTER, BIND or an OPTIONAL condition. A LIMIT 1 on an outer
OPTIONAL that supplies only unrelated columns can preserve the captured
bindings and row count. The compiler checks the condition and later captures
together. A join on a captured group key can return an unrelated MAX.
REDUCED keeps duplicate rows through release. A private sort key or a sorted
slice requires a catalogue entry with the corresponding circuit. Numeric keys
compare exact decimals with the rounded values of float and double literals.
NaN precedes negative infinity in ascending numeric order. Complete ties
use the canonical projected row, then occurrence index for identical rows.
MIN and MAX use the same term order, breaking equal keys by canonical input order.
The engine can order ties such as `1`, `1.0` and `1E0` differently. Add an
explicit tie-breaking key for reproducible slices across implementations.
GROUP_CONCAT preserves direct inline VALUES order and otherwise sorts by
the UTF-8 bytes of the operand. The engine can visit the same members in a
different order. A blank member makes the result unbound for its group.
Blank-node keys in ORDER BY, MIN and MAX can reveal the
relative order of their raw labels through the released rows. When a concatenation
feeds another concatenation or a private sort, the compiler sizes the read
from the public member count, spelling bound and UTF-8 separator length.
ORDER BY separates dates and dateTimes, using the full fractional part and
timezone offset. A local time precedes a zoned time at the same instant in
ascending order.
The public `openingProfile` option accepts `'wide'` for resource, datatype IRI
and object spellings up to 256 UTF-8 bytes and language tags up to 128 bytes. A matching
catalogue entry is required. The compiler supports bounds up to four
credentials, 256 quads per credential and 64 result rows. A direct scan
feeding a private sort, GROUP_CONCAT or keyed GROUP BY reserves enough
space for all requested quads even with smaller `tableRowBounds`.
This includes intervening projections, aliases, groups and filters.
Direct path steps and scans with query blank nodes use this same rule.
For a bare ASK over acyclic triple patterns with query blank nodes, the
compiler tests compatibility without enumerating all combinations.
Optional `credentialQuadBounds` sets ordered slot limits. The compiler rounds
each limit up to the smallest fitting bucket in 4, 8, 16, 32, 64, 128 or 256.
Request validity uses
`notBefore` and `notAfter` in Unix seconds, defaulting to creation and an hour
later. `maxResultSize` defaults to the table bound; `maxPresentationBytes` defaults
to sixteen mebibytes. `inputCommitment` names an agreed salted dataset commitment.
Optional envelope policy, each a distinct compiled program:
`holderBinding: { issuers? }` (holder signs the request digest with the
credential's `confidenceMethod` Multikey; needs `openingProfile: 'long-objects'`),
`acceptedSnapshots: { digests, allowMissing? }` (verifier lists
`statusSnapshot({ list, purpose, bits }).digest`), `validityTime` and
`earliestCreated` (epoch milliseconds), `tableRowBounds` and `openingProfile`.

`openingProfile: 'indexed'` and `'indexed-presence'`, each with `openedRun`
(1 to 64, the opened run per credential and scan), select the indexed credential
suite and open a plan's scans against its signed index tree instead of
recomputing every signed quad. For both `issue` and `testIssue`, supply the
complete configuration above in `status.proofConfigNQuads` with the typed
cryptosuite name `schnorr-poseidon2-merkle-pos-2026`. A credential of the
ordinary member will not satisfy an indexed request. Both profiles are part of the plan
hash and need their own catalogue entries; `indexed-presence` and `indexed` for
the same query are different plans. The two have separate admission rules.
`'indexed'` opens a scan whose pattern has a constant predicate with a variable
subject, or three constants, in a plan with no closed-graph operator and no
envelope consumer beyond issuer authorization; `SELECT` and `LIMIT`/`OFFSET` are
both eligible. Any other plan or pattern falls back to full recomputation and
still answers exactly. The catalogue has no `'indexed'` entry that fixes or
bounds the object: such a program is very large and its native proofs are not
reliable. `'indexed-presence'` opens every scan pattern except
a constant subject with a variable predicate or object, but only in such a plan
that is an `ASK` with no `LIMIT`/`OFFSET`, and refuses anything else
with `presence requires positive ASK` when the request is created. Neither
profile admits `holderBinding` — that pair rejects with `indexed holder
binding`, so a holder-bound request keeps `openingProfile: 'long-objects'`. An
opened run longer than `openedRun` rejects `prove` with `capacity refusal` and
the `opened run` diagnostic, under either profile and whatever the plan's shape.
The two profiles count the run differently. For an `ASK` with one scan, no
`VALUES` and no filter other than one pushed interval, `'indexed-presence'`
first selects the first qualifying quad of each credential in primary-tree
order and applies `openedRun` to that selection, so two matching triples prove
with `openedRun: 1`. `'indexed'` counts every quad of the selected run before
any `LIMIT`/`OFFSET` slices it, so the same two triples refuse with
`opened run`.
Where a plan opens its scans, the presented credentials must come from pairwise
different issuers; a repeated issuer rejects with `indexed issuer repeated`.
An accepted proof thus shows, also in hidden mode, that the issuers differ and
that no scan selected more than `openedRun` triples of one credential. Tell the
holder before asking for consent.
Where an indexed plan falls back to full recomputation, two credentials are
admitted only when their issuers or their unsalted content (the quad count and
the sorted quad hashes) differ; the same quads issued twice by one issuer reject
with `CREDENTIAL_NOT_ADMITTED_ERROR`, whatever their tree salts. An
integer subtype whose datatype IRI is longer than the 41-byte datatype capacity,
such as `xsd:unsignedInt` or `xsd:nonNegativeInteger`, rejects where a filter or
a selector reads it, with
`capacity refusal: term opening datatype bytes`; the
[query-proofs skill](../zk-query-proofs/SKILL.md#issuance) lists the examples. Issuance under this cryptosuite requires a
`cred:credentialSubject` on the credential root, refuses an object literal
whose timezone only the legacy key reading accepts
(`indexed timezone reading`), and requires any `dcterms:created` in the proof
configuration to be a zoned `xsd:dateTime` (`indexed creation time`).

The holder calls `prove({ request, credentials, holder, statusLists })`, with
`holder` from `holderKeygen()` (or test-only `testHolderKeygen(seedHex)`).
An interpreter capacity failure rejects `prove` with `capacity refusal`. Supply
`onCapacityDiagnostic(reason)` to inspect the reason locally. The callback can
be async and may finish after `prove` rejects. Callback exceptions and promise
rejections are discarded. The underlying binding is `prepareProofWithCapacityDiagnostics`.
Set bits, unaccepted or missing lists and missing or unrequested holder keys
refuse before proving; out-of-window, too-old or foreign-holder credentials refuse
at witness execution. Without envelope fields, `prove({ request, credentials })`
needs no extra evidence. Request-window instants stay in Unix seconds.

Replay protection lives in the caller's synchronous, atomic, durable
`consume(nonce)` store. Return `fresh` or `alreadyConsumed`; throw on failure.
Use a shared namespace across methods. A `Set` is only an in-memory test store.
The method consumes the original challenge last, after proof and final validity.
Missing stores fail closed; refusals carry no report.

Successful reports bind `rule` to the query and plan hash, `issuers` to the whole trusted
key set used for membership authorization (unlike `@sparq-org/zk-result`, where
`issuers` lists the slots the proof used), `subject` to the holder-bound issuers
(empty without holder binding), `fresh` to
the consumed challenge, and `complete` to the presented roots. `issuerRoot` names
the bound trust root; `trustMembers` records the authorized identities, methods
and keys. The membership proof does not identify each hidden signer.
Do not interpret the trust list as evidence that every member contributed.
`status`, `validityTime`, `earliestCreated` and `tableRowBounds` appear only when
enforced.

Read the [package API and generated public-input layout](../../js/zk-query/README.md)
and the [Rust host adapter](../../crates/sparq-zk-query-wasm/README.md).
A source checkout builds bindings and pinned CRS with
`node js/zk-query/scripts/build.mjs`; circuit regeneration is a separate
`build-circuits.mjs` maintainer operation. Consumer tarballs are self-contained.
`CARGO_BUILD_JOBS` also limits concurrent native catalogue compilations; unset
means serial. Generated sources, the library bundle and the toolchain pins
together select the cache entry. Rebuilt programs and keys are checked against
the committed pins. A changed source bundle requires a full catalogue selection
for `--write-pins`. If the plan encoding changed, omit `--cases` so the builder
regenerates each stored example in place and rejects duplicate plan hashes.
With an unchanged bundle, omitted plans must still match
their generated build-input pins. The builder publishes under a lock after
every selected build succeeds and the catalogue revision still matches.
After rebuilding, regenerate every plan, key and fixture together; the catalogue
test rejects stale assets and examples whose Rust-derived plan differs.
Run `node js/zk-query/scripts/check-package.mjs` after the host rebuild.
It checks that the pinned CRS covers each key, including native-only plans.
If the native compiler extended its local CRS, verify the longer prefix,
update `crs.pins.json` and its catalogue digest, and rebuild the host.
The toolchain workflow's package job rebuilds the catalogue, runs the offline
live bridge and verifies its own completion ledger. The fast JavaScript job
checks pinned native proof verification and the portable operator prover.

The catalogue route is a trust assumption: in Node, holder and verifier both rely
on the package's digest-pinned mapping from plan to program and key, rebuilt in CI
from the native compiler. Only catalogued query shapes work, and the catalogue
fixes each shape's `tableRowBounds` and public `rowsPerTable` limit. Node checks
this allow-list when creating a request and before witness preparation. The native
holder defaults to the same list. See the [query-method contracts](../zk-query-proofs/references/query-method-contracts.md#holder-row-bucket-policy).

For a verifier-agreed `inputCommitment`, the holder passes the existing commitment's
salt as `backend: { type: 'native', presentationSaltHex }` (or the corresponding
WebAssembly option). The salt is a full hexadecimal byte string, goes only into
private witness inputs, and is checked against the stored commitment in Rust.
Omitting this prover option draws a fresh random presentation salt.

The request field `openingProfile` defaults to `solid`. The Rust generator also
accepts `long-objects`, `extended` and `wide`. The `wide` profile allows 256-byte
IRIs, including datatype IRIs, 256-byte object lexicals and 128-byte language
tags. Changing the profile changes the plan hash. Availability in Node depends
on the selected catalogue entry.

The consumer catalogue examples in
[`consumer-cases.mjs`](../../js/zk-query/scripts/consumer-cases.mjs) include the
sequential insurance count/completeness query, insurance NOT EXISTS without
period checks, trial with its medication-complete flag, the original unscoped
MIN comparison, and single-issuer degree IN with either the degree or only the
subject projected. The degree policy has plans for strings, canonical integers
and timezone-free dates. The first three preserve the consumer expressions and
use credential GRAPH scopes with issuer matches in `vcq:verifiedIssuers`.
Trial retains both age bindings and admits the full medication list.
Native tests prove true and false releases, including a recycled fraction of
0.29. The original MIN query checks only figures presented: it does not establish
supplier participation or a common lot. Use `target-recycled-min` for the scoped
lot and the distinct-issuer/value count conditions. Neither query establishes
completeness beyond presented signed roots. Research grade, not externally audited.

Native witness execution gives the pinned compiler a private process home under
its temporary work directory, including its dependency-cache lock. Catalogue
builds use a private home under their selected `--cache` directory. The parent
process home is unchanged; vendored source dependencies need no shared home cache.

The trial catalogue policy assumes one subject with one age, diagnosis and
completeness value in its credential: its outer tables use the smallest two-row bucket, while the
medication scan and filter retain their full list capacity. The pinned plan
admits up to sixteen exclusion constants. A dataset exceeding
any table bucket refuses; the query expressions are unchanged.

The test-only host call `testCorpusFixture` generates the same coverage
program as the native runner from the fixture ID, query and optional
`signed_profile` and `rows_per_table` fields. A signed profile selects
credential authentication. The response includes `planHash`, `name` and
`files`. The live agreement test checks all three against native generation.

## Optional local device approval

Research grade and not externally audited. Import the separate Node entry point
only when the holder has a trusted local P-256 provider.

```js
import { deviceHolder } from '@sparq-org/zk-query/device-holder';
const approve = deviceHolder(enrolledPublicKey, bytes => device.sign(bytes));
const body = await approve(stored, presentation);
```

Use the stored, checked request and the unmodified presentation from `prove`.
Send only `body` on success. Stop on rejection. Keep the existing verifier,
nonce store and holder binding checks. This adds a local signing step only.
See [provider and privacy assumptions](../../js/zk-query/README.md#local-device-approval).
