# Proof methods and comparisons

This detached Cargo workspace keeps experimental proof methods and comparisons
outside the root workspace, default engine build and wasm bundle.
[`answers`](answers/README.md) binds the verifier's multi-method request and
compares Ed25519 and P-256 full disclosure, ECDSA and BBS selective disclosure and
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
| `disclosed` | `urn:sparq:vcq:method:disclosed-reevaluation:v1` | disclosed credentials |
| `vole` (scripts, not a crate) | prototype for `urn:sparq:vcq:method:vole-designated-verifier` | zero-knowledge proof, interactive, designated verifier |
| [`aggregate`](aggregate/README.md) | joint count, sum and comparison with signed commitments | publicly verifiable release, verdict or refusal |
| `tee` | `urn:sparq:vcq:method:tee-attestation:v1`, platforms `aws-nitro` and `gcp-confidential-space` | attestation |

`disclosed` runs the relation that the `risc0-authenticated-rdf` v5 guest
proves (`zk/sparql-evaluator/model`, `authenticated_rdf::evaluate`) natively,
on credentials the holder discloses. Its dataset commitment is the one the
zkVM method computes, so one verifier-agreed commitment serves both methods.
It is the baseline for the cost of the zero-knowledge methods: the same
statement, checked without a proof. It rejects DESCRIBE and FROM / FROM NAMED
before evaluation, and checks the request's key table and the credentials'
counts and sizes before copying either. Its evidence is publicly verifiable:
anyone holding the request can check it, so it is transferable.

Where SPARQL 1.1 permits more than one result (OFFSET or LIMIT without an
ORDER BY that strictly orders the solutions, REDUCED, SAMPLE, GROUP_CONCAT,
floating-point aggregates), `disclosed` fixes the choice as follows: the holder
chooses through the set of credentials it sends (the relation orders them by
document hash, so their order does not matter), and the verifier accepts only
the result the shared evaluator computes for that set. The
method publishes no rule for which permitted result that is, so a verifier must
not rely on it.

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
Pinning the digest also pins the image's launch policy, so an approved image
must leave command override disabled: the verifier does not inspect
`cmd_override` or `env_override` in the token. As on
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
musl binary, CA bundle, launch policy allowing log redirect and environment
overrides of `REPS`, `IMAGE_DIGEST` and `AUDIENCE` only) without a
container daemon, pushes it to Artifact Registry and prints the image by
digest, which is the approved image digest. `tee/gcp/run.sh` runs that image
on one Confidential VM, which Compute Engine deletes after two hours at the
latest, collects the result lines and deletes the VM:

```sh
proof-methods/tee/gcp/build-image.sh            # prints REGISTRY/REPOSITORY@sha256:...
proof-methods/tee/gcp/run.sh REGISTRY/REPOSITORY@sha256:... 21
```

Research prototypes, not externally audited.

```sh
cargo test --release --manifest-path proof-methods/Cargo.toml
cargo run --release --manifest-path proof-methods/Cargo.toml \
  -p sparq-vcq-disclosed --example measure --features fixtures -- 31
```

`measure` prints one `SPARQ-BENCH-RESULT ` line per query and credential
count, followed by a JSON object: issuer, holder and verifier times in
milliseconds (median and quartiles) and presentation sizes, over the Q1–Q5
set in `disclosed/src/fixtures.rs`, which the `tee` driver also uses.
`answers`'s `measure_answers` example prints the same lines for full
disclosure, selective disclosure (`ecdsa-sd-2023`, `bbs-2023`) and zkRDF
through the answer protocol, over the same credentials with one issuer each.
Selective disclosure and zkRDF admit only a true positive ASK, so it also
measures the nearest positive ASK form of each query (`equivalent_of`) and
reports each refusal with `admitted: false` and its reason.
`bench-methods.sh [reps]` builds and runs both drivers, prints only those
lines and ends with a `SPARQ-BENCH-DONE ` status line.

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
