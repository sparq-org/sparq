# Proof methods and comparisons

This detached Cargo workspace keeps experimental proof methods and comparisons
outside the root workspace, default engine build and wasm bundle.
[`answers`](answers/README.md) binds the verifier's multi-method request and
compares full disclosure, ECDSA and BBS selective disclosure and
[zkRDF](../crates/sparq-zkrdf/README.md) with the existing circuit and zkVM. It is a
research-grade, unaudited local profile of the
[answer specification](../site/specs/zksparql-answers.typ).
The standalone V5 crates below take the internal V5 request, which omits the
outer audience, validity window, method offers and set of acceptable modes.
Their verify functions are building blocks: use the `DisclosedReevaluation` and
`TeeAttestation` adapters of [`answers`](answers/README.md), which bind the
request digest and consume the challenge.

| Crate | Method | Evidence kind |
|---|---|---|
| [`answers`](answers/README.md) | `sparq_zk_answers::ProofMethod` | query proof, receipt or authenticated disclosure |
| `disclosed` | `urn:sparq:vcq:method:disclosed-reevaluation:v2` | disclosed credentials |
| `vole` (scripts, not a crate) | prototype for `urn:sparq:vcq:method:vole-designated-verifier` | zero-knowledge proof, interactive, designated verifier |
| [`aggregate`](aggregate/README.md) | joint count, sum and comparison with signed commitments | publicly verifiable release, verdict or refusal |
| [`mpc-input`](../zk/sparql-evaluator/mpc-input/README.md) | what a holder of a three-party MPC run proves about its input | zero-knowledge proof that the shared input follows from signed credentials |
| `tee` | `urn:sparq:vcq:method:tee-attestation:v2`, platforms `aws-nitro` and `gcp-confidential-space` | attestation |

## One driving licence across issuance methods

Each column uses one issuance of the routing fixture's base licence. Every
admitted pair answers the same `age` ASK over the typed date of birth.
✓ means implemented, + means a positive ASK with a contained result,
× means excluded by the method's design and – means no implementation.
For the zkVM, **E** means executor-checked with no receipt produced for this
comparison. **E+** has the same evidence and the positive ASK restriction.
Receipt generation needs a separately approved guest and receipt helper.
BBS needs the larger session limit selected by
`authenticated_rdf::session_limit(Cryptosuite::Bbs2023)` for pairing checks.
The TEE comparison uses a local attestation signer and measures no hardware isolation.

| Proof method | Ed RDFC | P-256 RDFC | ES256 JWT | ECDSA SD | BBS | ML-DSA | Ed Merkle | Schnorr Merkle | zkRDF BBS |
|---|---|---|---|---|---|---|---|---|---|
| Full disclosure | ✓ | ✓ | ✓ | + | ✓ | ✓ | ✓ | – | – |
| Disclosed re-evaluation | ✓ | ✓ | ✓ | + | ✓ | ✓ | ✓ | – | – |
| TEE | ✓ | ✓ | ✓ | + | ✓ | ✓ | ✓ | – | – |
| zkVM | E | E | E | E+ | E | E | E | – | – |
| Selective disclosure | × | × | × | + | + | × | × | × | × |
| zkRDF | × | × | × | × | × | × | × | × | + |
| Circuit | – | ✓ | – | – | – | – | – | ✓ | – |

In order, the columns are `eddsa-rdfc-2022`, `ecdsa-rdfc-2019` with P-256,
`vc+jwt` with ES256, `ecdsa-sd-2023`, baseline `bbs-2023`, `mldsa44-rdfc-2024`,
`eddsa-sha256-merkle-2026`, `schnorr-poseidon2-merkle-2026` and
`zkrdf-bbs-sha256-v1`. The last uses a different message layout from W3C BBS.

The TEE and guest verify the issuer's base proofs privately. For ECDSA SD and
BBS, private verification and holder derivation require exactly
`mandatoryPointers == ["/issuer"]`. The input is expanded RDF, which loses
the original JSON paths. Public derived proofs instead carry statement
indices and can authenticate other signed mandatory sets. Full disclosure,
native replay and disclosed re-evaluation derive a public proof selecting all
statements. For [BBS](https://www.w3.org/TR/vc-di-bbs/) they check that zero
messages remain hidden and bind the proof to the request nonce.
[ECDSA SD](https://www.w3.org/TR/vc-di-ecdsa/) authenticates individual optional
statements without signing their count. A verifier can check every statement
received but cannot establish completeness. All methods therefore restrict
this suite to positive ASK witnesses. Selective disclosure can send a subset
under either suite.

Run `proof-methods/bench-issuance.sh` from the repository root. Each
`SPARQ-BENCH-RESULT` line carries one JSON object with the method, suite, query,
admission and either holder and verifier timings or a refusal and reason.
Each pair gets a fresh request. All methods use the same verifier and challenge
store for the run. Accepted rows report the verified method IRI in `method`
and the verified result kind in `result_kind`.
Circuit preparation is separate. `SPARQ-BENCH-DONE` gives the run status.
Unexpected execution failures make the script fail. Missing backends have
their own refusal and never substitute a replay for a receipt.

- Set `SPARQ_RECEIPT_HELPER` to the [answer_receipt executable](answers/README.md#methods)
  to run the zkVM pairs. By default the helper is unset. Set `SPARQ_GUEST_PIN`
  to the approved export's `pin.json` to override the local example pin.
- Circuit rows use the pinned tools and `SPARQ_CRS`, defaulting to
  `sparq_noir_query_crs` in the system temporary directory. Set
  `SKIP_CIRCUIT=1` to skip proving and emit explicit refusals.

## Standalone methods

`disclosed` uses the shared V5 relation in
`zk/sparql-evaluator/model` through `authenticated_rdf::evaluate_disclosed`.
Use `sparq_vcq_disclosed::present` and `verify` for public evidence. The TEE
handler calls `sparq_vcq_disclosed::evaluate_private` to evaluate private
credentials and return only the statement. The dataset commitment is the one the
zkVM method computes, so one verifier-agreed commitment serves both methods.
It is the baseline for the cost of the zero-knowledge methods: the same
statement, checked without a proof. It rejects DESCRIBE and FROM / FROM NAMED
before evaluation, and checks the request's key table and the credentials'
counts and sizes before copying either. Its evidence is publicly verifiable:
anyone holding the request can check it, so it is transferable.

The V5 methods and full disclosure use [canonical answers](../skills/zk-query-proofs/references/authenticated-rdf-model.md#select-results).
A missing time zone means UTC. Unordered SELECT bags use term order and
break blank-node ties by where the nodes occur in the table, then with
whole-table RDFC-1.0 labels. With `ORDER BY`, rows
tied on every key that differ only in blank nodes follow the credential's
own label order. That order is visible. Both forms number blank nodes from
`_:b0` on first use in the final table.

The verifier accepts only the result computed for the supplied credentials.
The choice of rows for `LIMIT` or `OFFSET` without `ORDER BY`, the value of
`SAMPLE`, the order in `GROUP_CONCAT`, the rounding of floating-point
aggregates and duplicate removal by `REDUCED` remain open.

`vole` proves the ACIR of the `zk/compose` circuits with QuickSilver instead
of UltraHonk, so both proof systems can be compared on the same statement; see
[`vole/README.md`](vole/README.md).

`acir` is a prototype that writes the ACIR for opening a committed
`xsd:integer` literal by hand, with one variable-length BLAKE3 in place of
the 20 fixed-length hashes the Noir result circuits constrain; see
[`acir/README.md`](acir/README.md).

`tee` runs the same relation inside an AWS Nitro Enclave. The enclave asks
the Nitro Secure Module for an attestation document whose `user_data` is the
SHA-256 statement digest and whose `nonce` is the request nonce; the verifier
validates the document's certificate path to the pinned AWS Nitro Enclaves
root G1 (RFC 5280, at the document's time and at verification time), its
ES384 COSE signature, its age, the enclave image measurement (PCR0) against
the ones it accepts, and the binding of statement and nonce. A document
verifies again until it is too old, so the `TeeAttestation` adapter of
`answers` makes the request nonce the request digest (query, audience, window
and challenge) and accepts each challenge once. The verifier must
trust AWS's attestation keys and hypervisor, the measured program and the
enclave's isolation; it learns the statement and the attestation document, but
not the credentials. The evidence is publicly verifiable and transferable.
Tests run the verifier against a test certificate authority of the same shape;
`tee/nitro/run.sh` builds the enclave image and runs Q1–Q5 on an instance with
Nitro Enclaves enabled. Only the hidden signature mode is supported.

On platform `gcp-confidential-space` the same relation runs in the workload
container of a Google Cloud Confidential Space VM (AMD SEV, or Intel TDX). The
workload asks the Confidential Space launcher (`POST /v1/token` on
`/run/container_launcher/teeserver.sock`) for a custom OIDC token whose
`eat_nonce` claim holds two nonces: the lowercase hex of the statement digest,
then the lowercase hex of the request nonce, the values Nitro carries in
`user_data` and `nonce`. The proof is that JWT. The verifier needs no network:
it checks the RS256 signature against Google's Confidential Space signing keys,
which it supplies as a JSON Web Key Set (published at the `jwks_uri` of
`https://confidentialcomputing.googleapis.com/.well-known/openid-configuration`),
any other algorithm being refused; then the issuer, the audience, `exp`, `nbf`
and `iat` with a freshness window, `swname` `CONFIDENTIAL_SPACE`, an accepted
`hwmodel` (`GCP_AMD_SEV`, `GCP_AMD_SEV_ES` or `GCP_INTEL_TDX` by default),
secure boot, `dbgstat` `disabled-since-boot` and the `STABLE` support attribute
of a production image (the debug image is refused unless a test flag allows
it), the container's `image_digest` against the approved digests (the
counterpart of PCR0), and the two nonces. The token is signed by Google's
attestation service, which checks the VM's AMD SEV or Intel TDX report and the
measured boot of the Confidential Space image and the container it launches.
The verifier therefore trusts the hardware vendor, Google's attestation service
and its signing keys, and the measured image identified by its digest.
The verifier refuses a token whose launch replaced the command
(`cmd_override`) or set an environment variable (`env_override`). Approve only
images whose launch policy allows neither. As on
Nitro, the evidence is transferable and the proof is not zero-knowledge in the
cryptographic sense; RS256 is not a post-quantum signature. Tests run the
verifier against tokens signed with locally generated RSA keys.

The workload binary `sparq-vcq-tee-cs` (crate `answers`, feature
`confidential-space`) is also the measurement driver: it fetches the key set
once over HTTPS, then for Q1–Q5 over 1 and 4 credentials times evaluation,
token fetch and verification separately and prints one line per entry, query
and credential count to the serial console. Entry `answers` goes through the
`TeeAttestation` method's `prove` and `verify` with a fresh request and
challenge each time (a query the method refuses gets one line with its
refusal); entry `building-block` calls `confidential_space::verify_attested`
over a model request whose nonce is a counter. `tee/gcp/build-image.sh` assembles a single-layer OCI image (static
musl binary, CA bundle, launch policy allowing log redirect only) without a
container daemon, pushes it to Artifact Registry and prints the image by
digest. That image is for measurement only: never approve its digest in a policy. `REPS` (default 21) is fixed in the
image at build time. `tee/gcp/run.sh` runs that image
on one Confidential VM, which Compute Engine deletes after two hours at the
latest, collects the result lines, checks the image digest they state and
deletes the VM:

```sh
proof-methods/tee/gcp/build-image.sh            # prints REGISTRY/REPOSITORY@sha256:...
proof-methods/tee/gcp/run.sh REGISTRY/REPOSITORY@sha256:...
```

Research prototypes, not externally audited.

```sh
cargo test --release --manifest-path proof-methods/Cargo.toml
cargo run --release --manifest-path proof-methods/Cargo.toml \
  -p sparq-vcq-disclosed --example measure --features fixtures -- 31
```

`measure` prints one line per query and credential count. Each line starts
with `SPARQ-BENCH-RESULT`, a space and a JSON object with issuer, holder and verifier times in
milliseconds (median and quartiles) and presentation sizes, over the Q1–Q5
set in `disclosed/src/fixtures.rs`, which the `tee` driver also uses.
`answers`'s `measure_answers` example prints the same lines for full
disclosure, selective disclosure (`ecdsa-sd-2023`, `bbs-2023`) and zkRDF
through the answer protocol, over the same credentials with one issuer each.
This driver uses the true-ASK `ZkRdf` profile. It measures positive ASK
variants (`equivalent_of`) and reports refusals with `admitted: false`.
The separate [`ZkRdfMatches` extension](answers/README.md#zkrdf) authenticates
individual SELECT and CONSTRUCT matches with `AuthenticatedMatches`.
It requires separate issuance with `sparq_zkrdf::Profile::Matches.issue` and
`Key::BbsMatches`. The ASK driver still uses `sparq_zkrdf::issue` and
`Key::Bbs`. It includes all matching witnesses in its selected credentials.
For single-witness ASK use `ZkRdfAskV3`, `sparq_zkrdf::Profile::AskV3.issue`
and `Key::BbsAskV3`.
For integer and timestamp casts of typed constants, use
`ZkRdfTypedMatches`, `sparq_zkrdf::Profile::TypedMatches.issue` and
`Key::BbsTypedMatches`. This method also returns `AuthenticatedMatches`.
For expressions over shown terms and shorter range proofs, use
`ZkRdfCompactMatches`, `sparq_zkrdf::Profile::CompactMatches.issue` and
`Key::BbsCompactMatches`.
A holder can use `ZkRdfMatches.available()` to skip rows missing an
OPTIONAL witness or a provable operand. Verification uses the original
offer and only counts positive matches. Selection accounts for envelope
size. Wallet-dependent refusals use `ZkRdf(ResultNotProvable)`.
Duplicate counts are lower bounds. By default, hidden equality is visible
and a projection can reveal join partners across rows. To skip conflicting
rows and separate independent hidden bindings, use
`ZkRdfMatches.separate_masks()` at the holder. Without DISTINCT the number
and shape of witnesses are visible. Original ASK positions reveal lexical
rank. Newly issued matches and ASK v3 credentials use a keyed order.
Stable statement positions can still link presentations.
The verifier trusts issuers to deduplicate signed triples.
`bench-methods.sh [reps]` builds and runs both drivers, prints only those
lines and ends with a `SPARQ-BENCH-DONE` status line.

The routing set compares the methods on the case each is routed to: a
driving licence from a licensing authority
(`disclosed/src/fixtures/licence.rs`, fixed layout, with an issuer-signed
`ageOver18` variant) and a wine shop's questions about its holder: the age
test against a cut-off date, a ground ASK of the signed age flag (and the same
claim with the subject as a variable), the whole credential as `SELECT *` and
as `CONSTRUCT WHERE`, and the holder's name. `answers`'s `measure_routing`
example runs them under full disclosure, both selective suites, zkRDF and the
circuit method (hidden mode; CONSTRUCT through the native method API, since
the answer envelope has no graph result); `tee`'s `measure_routing_native`
example runs the TEE relation natively, with a locally signed stand-in for the
attestation token, so it measures evaluation and verification but not the
token request. `bench-routing.sh [reps] [circuit-reps]` builds and runs both
and prints the same marker lines; the circuit rows need the pinned `nargo` and
`bb` on `PATH`.
