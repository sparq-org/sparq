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

Keep the verifier's own stored request. Its query, audience, bounds, challenge,
issuer set and key are authoritative. Do not substitute presentation metadata.
Missing catalogue plans and mismatched keys refuse. Request constants remain
public parameters, while capacities select a compiled shape.
The reserved issuer graph changes the plan encoding and all catalogue plan hashes.
Finish outstanding requests with the issuing package version or issue fresh requests
after upgrading.
Reissue requests for the one-row authenticated smoke profile after its plan
identity migration. Its verification key remains the same.

Set `policy.signatureMode` to `'revealed'` when creating the stored request to
disclose each credential's issuer Schnorr signature, signed digest word and
signer public key. These appear in credential-slot order in
`presentation.revealedSignatures` and link presentations of the same
credential. The verifier checks the signatures against trusted keys and the
proof checks the openings and issuer membership. The default `'hidden'`
keeps the issuer signature and per-slot signer key as private witnesses.
The circuit computes the signed digest and checks the signature. Both modes
keep credential openings, presentation salts and query traces private. The stored request
binds the mode to its digest and both modes use the same catalogue key.
The verification report lists the authorized roster in both modes. The revealed
presentation identifies the actual signer in each credential slot. The released
answer or roster can identify the signer even when hidden mode omits the disclosures.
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
`status`, if supplied, is `{ proofConfigNQuads }`, carrying the suite proof
configuration. It does not enable status enforcement; `acceptedSnapshots` does.

Policy requires `bounds`, `trustedIssuers`, `trustMembers` and `audience`.
Each trust member is `{ issuer, verificationMethod, publicKey }`; its key set
must equal `trustedIssuers`. Rust derives its canonical authorization root and
membership paths. Signed graphs must include a VerifiableCredential root and
issuer IRI, and the proof configuration must name the authorized verification
method. Issuance preserves the supplied graph; it adds no envelope properties.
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
refuses a subquery that uses an outer variable and omits it from its projection,
or an OPTIONAL right operand that uses an outer variable.
Optional
`credentialQuadBounds` sets ordered slot limits. Request validity uses
`notBefore` and `notAfter` in Unix seconds, defaulting to creation and an hour
later. `maxResultSize` defaults to the table bound; `maxPresentationBytes` defaults
to sixteen mebibytes. `inputCommitment` names an agreed salted dataset commitment.

Optional `policy.coverage: { authority, scope, credential }` requires an explicit
`inputCommitment`. Choose the authority's issuer IRI, verification-method IRI and
public key independently for this scope. The scope names `registry`, `subject`,
`claimTypes` (an IRI set), `method` and `profile` as IRIs, and `periodStart` and
`periodEnd` as a half-open historical interval in Unix seconds. The signer can
call `coverageDocument({ issuer, verificationMethod, scope, inputCommitment, asOf,
expiresAt })` and pass the returned fields to `issue({ issuer: signingKey, ...fields })`.
The interval ends at or before `asOf`. The request must be created in
`[asOf, expiresAt)`, and its validity window must fit within that interval.
When `notAfter` is omitted, its default is capped at `expiresAt`.
The profile accepts one to 64 distinct claim types and up to 64 KiB each for the
signed claims document and proof configuration. Request admission, stored
request reconstruction and the `layout` host operation reject excess bytes
with `coverage document size`.
The coverage authority and credential use 64-digit Schnorr public keys and a
128-digit signature, with an optional `0x` prefix on each.

Keep the detached credential and `coverageCheckedAt` in the stored request.
The latter records the verifier's creation time in Unix seconds. The holder passes only the
dataset's ordered source credentials to `prove`, with the original presentation
salt as `backend.presentationSaltHex`. The request digest includes the SHA-256 of
the RDFC-1.0 canonical signed coverage claims.

Optional envelope policy, each a distinct compiled program:
`holderBinding: { issuers? }` (holder signs the request digest with the
credential's `confidenceMethod` Multikey; needs `openingProfile: 'long-objects'`),
`acceptedSnapshots: { digests, allowMissing? }` (verifier lists
`statusSnapshot({ list, purpose, bits }).digest`), `validityTime` and
`earliestCreated` (epoch milliseconds), `tableRowBounds` and `openingProfile`.
The holder calls `prove({ request, credentials, holder, statusLists })`, with
`holder` from `holderKeygen()` (or test-only `testHolderKeygen(seedHex)`).
Set bits, unaccepted or missing lists and missing or unrequested holder keys
refuse before proving; out-of-window, too-old or foreign-holder credentials refuse
at witness execution. Without envelope fields, `prove({ request, credentials })`
needs no extra evidence. Request-window instants stay in Unix seconds.

## Verifying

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

`report.exactness` is `presented-dataset` without an anchor and `agreed-dataset`
with one. `report.coverage` appears after successful verification of a covered
request and gives the signed authority, verification method, scope, timestamps,
dataset commitment and digest. Use that signed scope when relying on coverage.

In Rust, `CoverageClaims::issuance_documents` builds suite inputs and
`Coverage::check_document_size` applies the N-Quads size limit to borrowed input.
`Coverage::verify` checks the detached credential against the chosen authority,
scope and anchor. `Coverage::check_valid_at` accepts a verifier-supplied instant
in Unix seconds. `Request::with_coverage(coverage, issued_at)` checks that instant
and the request window, then binds the verified evidence.
`StoredRequest::coverage_digest` exposes the protocol binding, and
`stored_request_encoding_profile` identifies the local byte encoding. The query
request retains the credential through `Request::coverage`.

Read the [package API and generated public-input layout](../../js/zk-query/README.md)
and the [Rust host adapter](../../crates/sparq-zk-query-wasm/README.md).
A source checkout builds bindings and pinned CRS with
`node js/zk-query/scripts/build.mjs`; circuit regeneration is a separate
`build-circuits.mjs` maintainer operation. Consumer tarballs are self-contained.
`CARGO_BUILD_JOBS` also limits concurrent native catalogue compilations; unset
means serial. Generated sources, the library bundle and the toolchain pins
together select the cache entry. Rebuilt programs and keys are checked against
the committed pins. A changed source bundle requires a full catalogue selection
for `--write-pins`. With an unchanged bundle, omitted plans must still match
their generated build-input pins. The builder publishes under a lock after
every selected build succeeds and the catalogue revision still matches.
After rebuilding, regenerate every plan, key and fixture together; the catalogue
test rejects stale assets and examples whose Rust-derived plan differs.
The toolchain workflow's package job rebuilds the catalogue, runs the offline
live bridge and verifies its own completion ledger. The fast JavaScript job
checks pinned native proof verification and the portable operator prover.

The catalogue route is a trust assumption: in Node, holder and verifier both rely
on the package's digest-pinned mapping from plan to program and key, rebuilt in CI
from the native compiler. Only catalogued query shapes work, and the catalogue
fixes each shape's row buckets (the holder's allow-list). A native party can check
any entry by compiling the plan itself.

For a verifier-agreed `inputCommitment`, the holder passes the existing commitment's
salt as `backend: { type: 'native', presentationSaltHex }` (or the corresponding
WebAssembly option). The salt is a full hexadecimal byte string, goes only into
private witness inputs, and is checked against the stored commitment in Rust.
Omitting this prover option draws a fresh random presentation salt.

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
