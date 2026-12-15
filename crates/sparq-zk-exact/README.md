# sparq-zk-exact

Experimental, externally unaudited, unpublished Rust crate. Opt in by depending
on this crate. The engine and its default build do not depend on it.

## 🚀 Quickstart

`urn:sparq:vcq:method:exact-g16:v1` admits one plan for one request entry,
one selected driving licence and one or two listed issuer keys. Set
`Request::{min_credentials,max_credentials}` to one and every `Issuer::schema`
to `columns::SCHEMA`. All issuers use the same suite and projection.

```sparql
PREFIX schema: <https://schema.org/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ASK { ?driver schema:birthDate ?dob . FILTER(?dob <= "2009-05-23"^^xsd:date) }
```

`Plan::lower` accepts variable names and a valid timezone-free four-digit
positive-year date cutoff. It refuses other comparisons, negation, zoned
dates, invalid dates, dateTimes, strings and the HTTP spelling of schema.org.
The entire default graph contributes. A missing date yields false and any
qualifying date suffices. The age flag is irrelevant. Requested validity,
freshness, status and holder checks return `UnsupportedChecks`.
The answers adapter refuses mixed entries and suites without trying
another method. Proving and verification use the same public plan.

## ✨ Issuance and coverage

Call `sparq_merkle_suite::columns::issue` with the complete default graph,
method IRI, Baby Jubjub signing key and fresh private random salt. The unique
VC root must have type `columns::LICENCE`, one issuer and a credential subject.
Up to 64 canonical statements contribute zero or a valid YYYYMMDD birth date.
Each field packs seven words high first with literal zero suffix padding.
The signature covers the schema, issuer tuple, salt, count, column and a
header binding graph, dictionary, residual partition, root and configuration.
`columns::open` recomputes these on import. The circuit checks the private
signature, authorization, schema, required slot, date constraints and exact ASK.

**Issuer participation is required.** The issuer asserts the exhaustive
projection. A verifier needing independent derivation must require a separate
full-opening profile checking all graph data and projections. This narrow
method cannot supply it or prove wallet completeness. Existing credentials
can supply claims for reissuance only with the issuer's approval.

| Existing issuance | Why a fresh companion signature is required |
|---|---|
| Schnorr/Poseidon2 Merkle or graph commitment | Even the same key signed a different root and message domain. |
| Ed25519/SHA-256 Merkle, salted or original | Neither root authenticates the column message. |
| LMS or ML-DSA Poseidon2 Merkle | The tree and signature scheme differ. |
| Ed25519, ECDSA or ML-DSA RDFC | The signature covers configuration and canonical RDF hashes. |
| Ed25519 JCS | The signature covers canonical JSON hashes. |
| ECDSA-SD or BBS | Base signatures cover other messages and derived views can omit dates. |
| zkRDF | BBS term slots and view proofs do not authenticate the complete column. |
| JWT or COSE | The envelope authenticates its encoded payload under a different algorithm. |

## Setup and trust model

Generate a template with `Setup::generate` and retain `setup.verifier()?`.
Publish only `setup.encode()`. For restoration, `VerifierKey::register_own`
requires an independently recorded SHA-256 digest of the complete artifact.
Use only your own setup or a registry under exclusive trust outside other
relying parties' control. Never reuse another verifier's key. Destroy setup
secrets after generation. The implementation persists none and zeroizes
owned secret buffers. Isolate setup to cover temporary copies and crash dumps.
Local test keys are test-only. Soundness assumes honest generation and
destruction. The generator could simulate proofs, giving deniability and
limiting third-party evidence to parties trusting that generator.

On request arrival, unconditionally prefetch the artifact before wallet access.
Call `HolderCache::prefetch(vk_digest, &bytes)` even on cache hits. This checks
the request pin and caches one complete artifact by digest. For randomized
setup, EstablishKey and CIRC-28 need a route where the key passes the holder
check against the compiled plan. Catalogue equality alone is insufficient.
The holder checks canonical group membership, power and quotient relations
and query vectors against its own Libsnark reduction using fresh independent
random batches. This adaptation of [Fuchsbauer](https://iacr.org/archive/pkc2018/10770155/10770155.pdf)
and [Abdolmaleki et al.](https://eprint.iacr.org/2017/599) requires review.
The holder self-verifies under the pinned key before returning evidence.
Only plain arkworks Groth16 and its strict three-point codec are supported.

The public input binds the request digest, domain, challenge, window, entry,
key digest, policy, bounds, cutoff, answer and compressed fresh commitment.
Derive independent bases by SHA-256 of ASCII `sparq/exact-g16/commit/v1`,
a byte index (blinder, high, low starting at zero) and big-endian u32 counter
from zero. Accept canonical big-endian y, choose smaller x, clear the cofactor
and require nonidentity prime subgroup membership. Blind two dataset hash
limbs with a fresh uniform scalar. Encode little-endian y with high bit x > −x.
BN254's classical strength limits active soundness. The passive hiding target
for honest proof bytes relies on fresh randomness and correct implementation.

## 📚 Exchange and disclosures

Use `StoredRequest::create(template, &owner, session)`. Keep the original.
The holder calls `StoredRequest::read(bytes, issuers, &approved)`, then
`present` with clock and consent. Call `verify` on the original with the
owner key, expected domain and shared durable `AcceptOnce` store. Credit only
`Acceptance::session`, even on relay. Evidence verification alone grants
nothing. The Unix store requires private durable storage, flock, directory sync
and an authoritative monotone clock. The draft uses inclusive UTC seconds.
The local answers comparison uses half-open windows. The companion still
requires registration under VCQ-AUT-1. No conformance claim is made.

The target disclosure is request, answer, result kind and fact of presentation.
Silence or diagnostics may disclose unsupported query, checks, suite or plan,
bad encoding, request, key or policy, unavailable or invalid credentials,
capacity, commitment or proof failure, withheld consent, time window or
deadline, replay or store failure. Keep causes local. Use a fixed public send
slot, uniform prefetch, local proving and unlinkable transport. This library
cannot hide network identifiers, timing, wallet search or cross-query inference.

Run `proof-methods/bench-routing.sh` for separate key generation, cold and
cached validation, evidence creation and carrier measurements. Run
`cargo test --release -p sparq-zk-exact -- --include-ignored` for proof tests.

## License

MIT
