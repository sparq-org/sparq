# Authenticated query proofs from Node

Research grade and not externally audited. `@sparq-org/zk-query` proves a bounded
query over complete Merkle-suite credentials. Exactness is closed-world: every
quad under each presented signed root is included. The holder chooses the roots
unless the verifier supplies an agreed dataset commitment. This does not establish
that every credential available elsewhere was presented. Repeated questions can
reveal more through their answers. Queries, capacities and released results are public.

Use `verify` on the full RDF result. For eligible catalogue plans it
recomputes projected bindings, checks unsliced order on disclosed keys
and checks terminal DISTINCT uniqueness. REDUCED retains duplicates.
Ordering on private blank-node keys can reveal the relative order of
credential labels. A blank member makes GROUP_CONCAT unbound for its group.
The `released-bindings` example combines these checks. Its constant filter
is folded at plan time. Issue a fresh request for the updated catalogue key.
Hidden inputs, removed rows and sliced results still require circuit checks.

## API

```js
import { issuerKeygen, issue, request, prove, verify } from '@sparq-org/zk-query';
const issuer = issuerKeygen();
const credential = issue({ issuer, graphNQuads, status });
const stored = request({ query, policy, nonce });
const { presentation, result } = await prove({ request: stored, credentials });
const checked = await verify({ request: stored, presentation, seenNonces });
if (!checked.verified) throw new Error(checked.reason);
```

The verifier stores its own request and supplies that copy to `verify`.

The second version of the circuit method replaces all catalogue plan hashes
and verification keys. Finish outstanding requests with the package version
that issued them, or issue fresh requests after upgrading.
A holder using the refreshed catalogue refuses a request with an older plan hash with
`stored request reconstruction differs`.

`policy` requires `bounds`, `trustedIssuers` and `audience`. Bounds contain
`credentials`, `quadsPerCredential` and `rowsPerTable`; trusted issuers are suite
public keys. `credentialQuadBounds` optionally refines ordered credential slots.
`trustMembers` supplies the verifier's complete authorization entries as
`{ issuer, verificationMethod, publicKey }`. Its key set must equal
`trustedIssuers`; missing entries or mismatched keys refuse. Rust derives the
canonical authorization root and membership paths from these entries.
The optional credential-envelope policy fields are described under
[Credential envelope](#credential-envelope).
Issuance signs the supplied graph without adding credential properties. For
query proving, supply a default graph with one VerifiableCredential root,
one issuer IRI and at least one `cred:credentialSubject` on that root. Omit
`vcq:verifiedIssuer` throughout. Budget at least three quads before adding
other claims. The issuer and the proof configuration's verification method
must match an authorized trust member.
Pass credentials in presentation order. Two credentials with the same issuer
IRI and canonical quads cause `CREDENTIAL_NOT_ADMITTED_ERROR` in either
signature mode, even when issued with different tree salts.
The default graph is the merge of credential claims. The method derives
`vcq:verifiedIssuer` assertions from the authenticated trust members and places them
in `<https://w3id.org/sparq/vcq#verifiedIssuers>`. `GRAPH ?g` ranges over the
credential graphs and that reserved graph.
`notBefore` and `notAfter` are Unix seconds; defaults start at request creation
and end an hour later. `maxResultSize` defaults to the table bound and
`maxPresentationBytes` to sixteen mebibytes. `inputCommitment` optionally binds
an agreed salted dataset commitment. Bounds and policy values come from the stored
request and never from presentation structure.

Set `policy.signatureMode` to `'revealed'` when creating the verifier's request.
The default is `'hidden'`. The issuer signature and per-slot signer key are
private witnesses, and the circuit computes the signed digest and verifies
the signature. Revealed mode changes the request digest and uses the same
catalogue plan and key. The verifier reconstructs the mode from its stored request.
In revealed mode the presentation carries `signatureMode: 0` and one
`revealedSignatures` entry per credential in slot order. Each entry names its
`securingMechanism`, `cryptosuite` and `verificationMethod`, then contains a
32-byte signed digest word (`message`), the signer's compressed `publicKey` and
the issuer Schnorr `signatureHex`, all in hex. These disclosures link repeated
presentations of the same credential. The verifier takes each issuer from the
`trustMembers` entry with that verification method and refuses a record whose
key or suite disagrees. It checks the signatures before proof verification. The
circuit binds the disclosed digest, key, verification method and issuer to the
opening in the same slot and to the verifier's issuer root.
Hidden presentations carry `signatureMode: 1`. Credential openings, presentation
salts and query traces are private in both modes.

Nonce and test seeds are full hexadecimal byte strings. Returned nonce strings
are canonical lowercase hexadecimal. Production `secretKeyHex` is opaque random
secret material for the suite's key derivation. `issuerKeygen()` takes no seed.
`testIssuerKeygen(seedHex)` returns a deterministic test issuer;
`testIssue({ issuer, graphNQuads, status, seedHex })` uses the suite's deterministic
issuance entry point and refuses production issuer objects. Ordinary `issue`
draws a fresh platform-CSPRNG salt and refuses an issuance seed.

Issuance requires `status`, `{ proofConfigNQuads }`: the complete Data Integrity
proof configuration. It has exactly these statements about one blank node, with an
optional `<http://purl.org/dc/terms/created>` statement whose `xsd:dateTime` literal
has a time zone:

```turtle
_:proof <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/security#DataIntegrityProof> .
_:proof <https://w3id.org/security#cryptosuite> "schnorr-poseidon2-merkle-2026"^^<https://w3id.org/security#cryptosuiteString> .
_:proof <https://w3id.org/security#proofPurpose> <https://w3id.org/security#assertionMethod> .
_:proof <https://w3id.org/security#verificationMethod> <https://issuer.example/#key> .
```

For indexed issuance, use the same statements with the typed cryptosuite name
`schnorr-poseidon2-merkle-pos-2026`. Both suites require the complete configuration
and refuse additional statements. Only the ordinary member applies the MRK-62
exclusions to graph literals. Use `acceptedSnapshots` for status enforcement.

### Credential envelope

Every request authenticates issuers through `trustMembers`. A request may also ask
for any of the following; each one changes the compiled program, so only
catalogued combinations prove.

- `holderBinding: { issuers? }` requires a holder signature over the complete
  request digest by the key each credential names as its
  `confidenceMethod` Multikey. Omit `issuers` to bind every credential; a list
  binds only credentials from those issuers. The holder passes `holder` (from
  `holderKeygen()`, or `testHolderKeygen(seedHex)` in tests) to `prove`. Holder
  multikeys need `openingProfile: 'long-objects'`.
- `acceptedSnapshots: { digests, allowMissing? }` requires every
  `credentialStatus` entry to open an unset bit in a status list whose snapshot
  the verifier accepted. The verifier lists `statusSnapshot({ list, purpose, bits }).digest`
  for each list it checked; the holder passes the same lists as `statusLists`.
  `bits` has one `0` or `1` per entry. `allowMissing` admits credentials
  without a status entry.
- `validityTime` (epoch milliseconds) requires `validFrom <= validityTime <= validUntil`.
- `earliestCreated` (epoch milliseconds) requires the proof configuration's
  `created` instant to be no earlier.
- `tableRowBounds` gives one row limit per plan node in plan order. The catalogue
  allow-lists the compiled buckets and exact `rowsPerTable` limit before witness
  preparation. An intermediate row overflow refuses proving.
- `openingProfile` selects `solid` (default), `long-objects`, `extended` or
  `wide`. The wide profile admits up to 256 UTF-8 bytes for resources,
  datatype IRIs and object spellings and 128 bytes for language tags.
  It requires a matching catalogue entry.
- `openingProfile: 'indexed'` and `'indexed-presence'` select the indexed
  credential suite `schnorr-poseidon2-merkle-pos-2026` and open a plan's scans
  against its signed index tree. Both require `openedRun`, the opened-run
  capacity per credential and scan, between 1 and 64; both are part of the plan
  hash, so an indexed request needs its own catalogue entry. Issue the
  credentials with that cryptosuite in `status.proofConfigNQuads`. The two have
  separate admission rules. `'indexed'` opens a scan whose pattern has a
  constant predicate with a variable subject, or three constants, in a plan
  with no closed-graph operator and no envelope consumer beyond issuer
  authorization; `SELECT` and `LIMIT`/`OFFSET` are both eligible, and any other
  plan or pattern falls back to full recomputation with the same answer. The
  catalogue has no `'indexed'` entry that fixes or bounds the object: such a
  program is very large and its native proofs are not reliable.
  `'indexed-presence'` opens every scan pattern except a constant subject with a
  variable predicate or object, but only in such a plan that is an `ASK` with no
  `LIMIT`/`OFFSET`, and refuses anything else with
  `presence requires positive ASK`. Neither admits
  `holderBinding`: that combination refuses with `indexed holder binding`, and a
  holder-bound request uses `long-objects` instead. A run longer than
  `openedRun` is an `opened run` capacity refusal, never a truncation, under
  either profile. For an `ASK` with one scan, no `VALUES` and no filter other
  than one pushed interval, `'indexed-presence'` first selects the first
  qualifying quad of each credential in primary-tree order and applies
  `openedRun` to that selection; `'indexed'` counts the whole selected run
  before any `LIMIT`/`OFFSET` slices it. So two matching triples prove under
  presence with `openedRun: 1` and refuse under range. Where a plan opens its
  scans, the presented credentials must come from pairwise different issuers; a
  repeated issuer refuses with `indexed issuer repeated`. An accepted proof thus
  tells the verifier, also in hidden mode, that the issuers differ and that no
  scan selected more than `openedRun` triples of one credential; tell the holder
  before asking for consent. Where an indexed plan
  falls back to full recomputation, two credentials are admitted only when
  their issuers or their unsalted content differ; the same quads issued twice
  by one issuer refuse with `CREDENTIAL_NOT_ADMITTED_ERROR`.
  Issuance under this cryptosuite requires a `cred:credentialSubject` on the
  credential root, refuses an object literal whose timezone only the legacy
  key reading accepts (`indexed timezone reading`), and requires any
  `dcterms:created` in the proof configuration to be a zoned `xsd:dateTime`
  (`indexed creation time`).

```js
const holder = holderKeygen();            // holder keeps secretKeyHex
const snapshot = statusSnapshot(list);    // verifier checks the list, keeps snapshot.digest
const { presentation } = await prove({ request: stored, credentials, holder, statusLists: [list] });
```

A set status bit, a list whose snapshot the request does not accept, a missing
list and a missing or unrequested holder key refuse before proving. A credential
outside its validity window, older than `earliestCreated`, or bound to another
holder key has no witness and refuses at native witness execution. Request-window
instants (`notBefore`, `notAfter`) stay in Unix seconds.

`prove` returns `{ presentation, result }`. ASK results contain `boolean`; SELECT
results contain `variables` and ordered `rows` of RDF term strings or `null` for
unbound positions. Duplicate rows are retained when the query requires them.
An interpreter capacity failure rejects `prove` with `capacity refusal`.
Supply `onCapacityDiagnostic` to receive the reason locally. The callback can
be async and may finish after `prove` rejects. Callback exceptions and promise
rejections are discarded. Keep its output on the holder's machine.
`verify` returns `{ verified, released, reason?, report }`. Refusals contain no
report. Successful reports contain `rule` with the exact query and plan hash,
`issuers` with the whole trusted public-key set relied on for membership
authorization (this differs from `@sparq-org/zk-result`, whose `issuers` lists the
slots the proof used, so do not read the two fields the same way),
`subject` with the issuers whose credentials are holder-bound (empty without
holder binding), `fresh` with the consumed
challenge, `complete` relative to the presented roots, and the bound `issuerRoot`
and canonical `trustMembers` authorization set.
The report lists the authorized roster in both modes. Hidden mode omits the issuer
signature and per-slot public key from the disclosure list. The released answer or
trust roster can still identify the signer. In revealed mode
`presentation.revealedSignatures` identifies the signer for each credential slot.
`status`, `validityTime`,
`earliestCreated` and `tableRowBounds` appear only when the request enforces them;
no per-predicate issuer guarantees are reported.

Replay protection lives in the caller's store. A durable store implements
synchronous atomic `consume(nonce)` returning `fresh` or `alreadyConsumed`,
throwing on infrastructure failure. It must coordinate concurrent verifiers and
share a challenge namespace across methods. A `Set` is supported for in-memory
tests. Consumption follows statement, key, proof and final validity checks.
Missing stores fail closed.

### Local SQLite acceptance example

[acceptance.mjs](examples/acceptance.mjs) is an opt-in, externally unaudited
source example for Node 24. It uses the existing verifier and a caller-owned
SQLite connection. Run from the built source package directory.

```js
import { DatabaseSync } from 'node:sqlite';
import { initialize, updateIssuer, updateSetup, verifyOnce } from './examples/acceptance.mjs';

const db = new DatabaseSync(databasePath, { timeout: 5000 });
try {
  initialize(db);
  // Administrative provisioning only, from independently approved local records.
  updateIssuer(db, approved.issuer, 1, approved.publicKey);
  updateSetup(db, approved.planHash, 1, approved.verificationKey);
  // In the verifier, use the request saved by the relying party.
  const result = await verifyOnce(db, { request: stored, presentation });
  if (result.verified) console.log(result.released);
} finally {
  db.close();
}
```

Provision each issuer and plan once. Separate administrative updates from
presentation handling. Rotate with a higher positive safe integer revision
and new lowercase hex bytes, or withdraw with a higher revision and `null`.
One key is active per issuer IRI and one verification key per plan hash.
Moving to a different plan or issuer requires explicitly withdrawing the old
scope. The existing trust-member, method, catalogue and CRS checks still apply.
The example manages verification key approval only, without changing setup files.

The verifier checks the proof outside the write lock. Its final synchronous
callback starts an immediate transaction and checks every trusted issuer
(the signer can be hidden) and the plan key before inserting the unique nonce
and request digest. The receipt is the acceptance record. A committed receipt
survives a lost reply. External effects are outside this transaction.
Keep the full history and receipts in one durable, access-controlled database
shared across methods. Use a dedicated connection outside other transactions.
Treat exceptions and unverified results as refusals.

Revision checks and retained retired bytes prevent rollback within that
database. Restoring an older database also rewinds its history and receipts.
Resume only after reconciling both with an independent current record.
Protect the database as linkable verifier data. No secrets are needed.

For a verifier-agreed `inputCommitment`, the holder passes the existing commitment's
salt as `backend: { type: 'native', presentationSaltHex }` (or the corresponding
WebAssembly option). The salt is a full hexadecimal byte string, goes only into
private witness inputs, and is checked against the stored commitment in Rust.
Omitting this prover option draws a fresh random presentation salt.

## Prover backends and catalogue

A plan hash identifies a query shape. It does not identify the compiled circuit,
which can change between releases while the hash stays the same. Program identity
is the plan hash together with the `acirSha256` and `vkSha256` digests pinned in
the catalogue entry. A file that differs from its digest is refused, and so is a
stored request whose key is not the one pinned to its plan hash. An application
that keeps its own keys must index them by both values.

The default `native` backend executes pinned native binaries on the holder's
machine, offline, as child processes. It is not a network service. Supply
`backend: { type: 'native', nargoPath, bbPath }`, or set `SPARQ_NARGO` and
`SPARQ_BB`; neither environment variable has a default. Each executable is copied
to a private temporary directory and checked against the version and digest in
[the binary pin file](assets/toolchain.pins.json) before execution. Pins select by
Node's `process.platform` and `process.arch`: `linux-x64`, `darwin-arm64` (Apple
Silicon) and `darwin-x64` (Intel macOS) are supported. Other platforms refuse with
`ProverRefusal: native platform has no binary pin`.
Use the official [nargo 1.0.0-beta.21 release](https://github.com/noir-lang/noir/releases/tag/v1.0.0-beta.21)
and [bb 5.0.0-nightly.20260324 release](https://github.com/AztecProtocol/aztec-packages/releases/tag/v5.0.0-nightly.20260324):

| Native platform | nargo archive | bb archive |
| --- | --- | --- |
| `linux-x64` | `nargo-x86_64-unknown-linux-gnu.tar.gz` | `barretenberg-amd64-linux.tar.gz` |
| `darwin-arm64` | `nargo-aarch64-apple-darwin.tar.gz` | `barretenberg-arm64-darwin.tar.gz` |
| `darwin-x64` | `nargo-x86_64-apple-darwin.tar.gz` | `barretenberg-amd64-darwin.tar.gz` |

Extract `nargo` and `bb` and supply their paths; the pins hash the executables,
not the compressed archives. Secret inputs use private files,
child output is bounded and untrusted, and temporary files are removed afterwards.

Catalogue entries marked `wasmProving` admit the opt-in WebAssembly backend and
run the same successful-proof and refusal contracts in the live suite, including
queries spanning credentials. Native remains the default.

The six Solid App Suite target queries (insurance 1a and 1b, trial eligibility,
and the recycled-content MIN, SUM and HAVING forms) are catalogued with their full
credential envelopes: issuer trust, status, validity and freshness on all six,
holder binding on the insurance and trial targets, and per-node row bounds. They
prove with the native backend only; the live suite proves and verifies each one
from Node and checks the envelope refusals.

`backend: 'wasm'` selects the in-process witness and prover implementation for
catalogue entries that admit it. Other entries return a refusal before witness
preparation. The 32-bit WebAssembly prover handles programs up to a dyadic
circuit size of 2^21 within its four-gibibyte memory; it refuses larger programs
up front, and no catalogue entry above that size admits it. Allocation errors reported by that backend become refusals. The same
internal interface exercises supplied-cell operator fixtures without an issuer
or credential-authentication claim.

The catalogue route is a trust assumption. In Node, neither party compiles: holder
and verifier both rely on the published package for the mapping from a plan to its
program and verification key. That mapping is pinned by digest inside the host
bindings and rebuilt in CI from the native compiler. Only catalogued query shapes
are accepted; any other query refuses with `missing catalogue plan`. A party with
the native toolchain can check any entry independently by compiling the plan
itself and comparing the program and key digests.

Proofs exist only when every intermediate table fits its row bucket, so a verifier
that could choose buckets freely could learn an unreleased intermediate count from
which requests succeed. In Node the catalogue fixes the buckets for each query
shape and acts as the holder's allow-list; callers cannot pick other buckets.

[The catalogue](assets/catalogue.json) is addressed by the Rust-derived plan hash.
Keys, artifacts, library sources and CRS are pinned and checked before use.
Unknown plans and keys differing from the catalogue refuse. Native compilation
and key creation belong to the separate maintainer `scripts/build-circuits.mjs`
step; authenticated compilation follows the catalogue's compiler-agreement policy.
Operator compiler agreement is a live-toolchain ratchet: every passing operator
program, including those that pull in the XPath library, must reach ABI and
bytecode agreement. Key agreement is claimed only up to the WebAssembly prover
bound below. A larger program is recorded separately, and a live check retains
its native key. Above that bound, a program on which the WebAssembly compiler
traps for memory keeps its native key with no agreement claim, and a program
beyond the bundled CRS is counted with no claim at all. The evidence summary
counts both. The check runs apart from the package's live suite: the CI run
after merges checks a bounded selection with at least one program for each circuit operator
function, and the full sweep checks every program. A local run can reuse completed checks by
setting `SPARQ_QUERY_AGREEMENT_CACHE` to a directory, where entries bind the
program contents, toolchain versions and native binary pins, bundled CRS pins,
and agreement code.
Cache hits publish only the result JSON, marked `cached`, in the program evidence
directory. The maintainer source snapshot carries the query core and tagged
dependencies as local files, so native witness execution needs no network or
warmed user dependency cache.

The maintainer prepack check refuses missing or mismatched assets and dependencies.
Consumer tarballs include bindings, dependencies, sources, catalogue artifacts
and CRS. Installation has no build hook. A source checkout runs
`node scripts/build.mjs` after installing locked dependencies; that maintainer
step uses Cargo and the matching binding generator and fetches pinned CRS.
The proof packages share generated support files copied from
the repository's `js/zk-shared` sources; drift checks keep their runtime settings,
pins and offline wrapper aligned.

## Maintainer checks

Run `node js/zk-query/scripts/paper-bench.mjs --help` for the catalogue benchmark.
Build `cargo build --locked --release -p sparq-zk-query --example paper_bench`
for the independent engine check and follow the [paper harness setup](../../crates/sparq-zk-query/examples/paper_bench/README.md)
for the Node assets and pinned tools.

Install locked dependencies with `npm ci --ignore-scripts --prefix js/zk-query`,
then build with `node js/zk-query/scripts/build.mjs`. The build also generates
shared support for the sibling package. Run the fast suite with
`python3 js/zk-query/scripts/offline.py node --test --test-concurrency=1 js/zk-query/test/*.test.js`.
The offline wrapper also works before a build, directly from a source checkout.

`build-circuits.mjs` regenerates missing catalogue artifacts and checks their pins.
Its `--cache` directory retains completed native compilations; `--cases` accepts
query/bounds profiles and `--write-pins` explicitly updates maintainer pins.
When the source bundle changes, a pin update must include every catalogue plan.
With the same bundle, the builder regenerates omitted examples and requires
their build-input digests to match the existing pins.
The builder stages the bundle, rebuilt programs and keys, and new catalogue.
It publishes under an OS file lock acquired through Python 3 after every selected
build succeeds and the catalogue revision still matches. The next writer rolls
back an interrupted publication using the staged backups. Unchanged catalogue
contents require no rewrite. Retry if another publisher holds the lock or has
updated the catalogue.
`sources.mjs` uses the same lock and regenerates the bundle only when it matches
the existing catalogue pin.
`CARGO_BUILD_JOBS` also bounds concurrent catalogue builds, defaulting to serial
when unset. Duplicate plan hashes share a build and must generate identical sources.
The build-input pin covers the generated files, the library bundle and the
toolchain pins. It also selects the cache directory for the program and key.
The builder stages each native build in a temporary directory and renames it
into the cache after both commands succeed and the key is nonempty. It
regenerates cache entries from older versions on demand.
Catalogue checks derive each example's plan again through Rust and reject stale
key or program files left over from a rebuild. An example's optional `envelope`
(`holder`, `status`, `validity`, `freshness`, `tableRowBounds`, `openingProfile`)
names the policy features its program enforces.
Rebuild bindings after a pin update. An absent compiled plan refuses with
`missing catalogue plan` rather than choosing a different capacity.

The JS workflow runs issuance, stored-request refusals, a frozen native proof,
report checks, binary refusals and shared/layout drift checks without native
proof tools. The toolchain workflow rebuilds the catalogue and runs the explicit
Rust `live` test target, which invokes the offline Node live suite for available
authenticated profiles, a supplied-cell WebAssembly proof verified natively and
independent native seeded issuance. Separate jobs run the coverage-manifest
agreement ratchet.
The private live harness takes `SPARQ_QUERY_TEST_DIR` for resumable evidence and
`SPARQ_ISSUANCE_REFERENCE` for its freshly built native reference executable.
Neither variable affects the installed API.

<!-- catalogue-pending:start -->

All listed test profiles have pinned catalogue entries.
<!-- catalogue-pending:end -->

## Public-input layout

The following section is generated through the query crate's layout and audited
artifact ABI. Arrays flatten in declaration order; cells use the shown field
order, and SELECT tables emit padded rows before their length. Scalars use
canonical big-endian field words. Array lengths come from the audited ABI; byte digests retain their fixed length.
Bounds flatten as credential, quad and row limits.

<!-- public-input-layout:start -->

- `request_digest: [u8; length]`
- `input_commitment: [u8; length]`
- `signature_mode: u8`
- `bounds: [u32; length]`
- `parameters: [TermCell; length]`
- `indices: [u32; length]`
- `result: bool`
- `result_digest: [u8; length]`
- `issuer_root: Field`
- `issuer_depth: u32`
- `holder_required: bool`
- `holder_issuers_present: bool`
- `holder_issuer_count: u32`
- `holder_issuers: [Field; length]`
- `status_required: bool`
- `allow_missing_status: bool`
- `snapshot_root: Field`
- `snapshot_depth: u32`
- `validity_required: bool`
- `now: u64`
- `freshness_required: bool`
- `earliest_created: u64`
- `credential_quad_bounds: [u32; length]`
- `revealed_count: u32`
- `revealed_messages: [Field; length]`
- `revealed_keys: [Field; length]`
- `revealed_methods: [Field; length]`
- `revealed_issuers: [Field; length]`

Cell field order: `bound`, `kind`, `enc`, `key_class`, `key`, `dt`, `lang`, `scope`.
SELECT table field order: `rows`, `len`.
<!-- public-input-layout:end -->

## License

MIT.

## Solid consumer catalogue

The query texts and capacity policies live in
[`scripts/consumer-cases.mjs`](scripts/consumer-cases.mjs). They are checked
against the catalogue by the package tests and packaging gate.

| Example | Query contract |
| --- | --- |
| `consumer-insurance-count` | The consumer's separate threshold/count/completeness BINDs, scoped to licensing and claims-register issuers. |
| `consumer-insurance-absence` | The consumer's NOT EXISTS claim-date test, scoped to the claims register, without added period checks. |
| `consumer-trial` | Both age bindings, diagnosis equality, excluded-medication IN and the original medication-complete flag, scoped to the practice. |
| `consumer-recycled-min` | The exact original unscoped MIN comparison, including a proved false release below the threshold. |
| `consumer-degree` | Projected degree IN ("BSc", "MSc") inside one university's GRAPH scope. |
| `consumer-degree-hidden` | The same membership with only the subject projected. |
| `consumer-degree-typed` | Projected degree IN over canonical integer or timezone-free date constants in the same issuer scope and policy. |
| `consumer-degree-typed-hidden` | The same typed membership with only the subject projected. |

The insurance and trial variants add issuer declarations and GRAPH scopes to the
original consumer expressions. They do not replace completeness flags with
period predicates. Absence is relative to the presented signed roots.
The original recycled MIN does not require any particular suppliers to contribute
or restrict the lot. The existing `target-recycled-min` is the recommended scoped
replacement when those requirements apply: it fixes the lot, restricts supplier
IRIs, and requires both three distinct issuers and three values. Removing these
conditions changes the question. A verifier trust roster alone does not prove
that every listed supplier contributed. Both queries compare native decimals.

Run the native consumer proof suite after building the host and catalogue:

```sh
node --test js/zk-query/scripts/consumer-live.mjs
```

Set `SPARQ_NARGO` and `SPARQ_BB` to the pinned binaries. The live toolchain gate
also runs this suite. It checks matching and nonmatching degree credentials for
both projections, boolean false branches, changed results and non-catalogue
query refusals. Standalone runs use a private temporary evidence directory.
Set `SPARQ_QUERY_TEST_DIR` to reuse completed evidence across runs.
Research grade, not externally audited.

Native witness execution gives the pinned compiler a private process home under
its temporary work directory, including its dependency-cache lock. Catalogue
builds use a private home under their selected `--cache` directory. The parent
process home is unchanged; vendored source dependencies need no shared home cache.

The trial catalogue policy assumes one subject with one age, diagnosis and
completeness value in its credential: its outer tables use the smallest two-row bucket, while the
medication scan and filter retain their full list capacity. The pinned plan
admits up to sixteen exclusion constants. A dataset exceeding
any table bucket refuses; the query expressions are unchanged.
