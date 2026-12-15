# sparq-zk-exact

Experimental, externally unaudited, unpublished and opt-in. The engine stays independent.

## 🚀 Quickstart

`urn:sparq:vcq:method:exact-g16:v1` admits one entry and one or two listed keys.
Set both credential bounds to one, every `Issuer::schema` to `columns::SCHEMA`
and `Request::allowed_types` to `vec![columns::LICENCE.into()]` (`allowedTypes`).

```sparql
PREFIX schema: <https://schema.org/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ASK { ?driver schema:birthDate ?dob . FILTER(?dob <= "2009-05-23"^^xsd:date) }
```

`Plan::lower` accepts renamed variables and a valid timezone-free positive
four-digit-year cutoff. Other operators, datatypes and predicate IRIs refuse.
Any qualifying date in the default graph suffices. Missing dates yield false.
This bearer profile ignores age flags. Validity, freshness, status and holder
checks fail admission with `UnsupportedChecks`. The adapter refuses mixed suites.

## ✨ Issuance and coverage

Call `sparq_merkle_suite::columns::issue` with the default graph, method IRI,
dedicated Baby Jubjub key and fresh random salt. The unique VC root needs type
`columns::LICENCE`, one issuer and a subject. Pack up to 64 YYYYMMDD or zero
words into fields, seven each, high first with literal zero suffix padding.
The signature binds issuer, schema, salt, count, column and a header covering
graph, dictionary, residual partition, root, configuration and SHA-256 type digest.
Both digest limbs enter the public statement and signature check. Column signatures
use dedicated nonce and challenge tags. Reissue earlier companions and regenerate keys.

Use `Imported::import(&credential)?` once to check the graph and signature and
retain an immutable private projection. Each proof checks signature, authorization,
type, required slot, dates and exact ASK. The issuer asserts exhaustive projection.
Independent derivation requires a separate full-opening profile. This method
cannot prove wallet completeness. Only the issuer can issue a companion.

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
the request pin and caches one complete artifact by digest. A verifier can
assign a unique key per holder and recognize a returning cache by fetches,
latency or refusal on a miss. Fetch on every request with identical network
behavior, or require a common public key publication log. For randomized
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

Keep the original `StoredRequest::create(template, &owner, session)?`. The holder
calls `StoredRequest::read(bytes, issuers, &approved)?`, then
`present(&approved, origin, &wallet, now, consent)`. Supply the authenticated
transport origin independently to prevent relay. After exact origin and public
size checks, consent receives only the request. Return `Some(index)` to authorize
either answer from one entry or `None` to decline before wallet lookup.
Call `verify` on the original with the owner key, domain and durable shared
`AcceptOnce` store. Credit only `Acceptance::session`. The Unix store requires
private storage, flock, directory sync and an authoritative monotone clock.
Draft UTC seconds are inclusive. The answers adapter uses half-open windows.
Companion registration under VCQ-AUT-1 remains open.

The target disclosure is request, answer, result kind and fact of presentation.
Silence or diagnostics may disclose unsupported query, checks, suite or plan,
bad encoding, request, key or policy, unavailable or invalid credentials,
capacity, commitment or proof failure, withheld consent, time window or
deadline, origin mismatch, replay or store failure. Holder read, presentation
and proving return only `Error::Refused`. Keep local diagnostics private.
Arkworks proving is variable-time. Its multiscalar multiplications skip zero
scalars and group by bit length. Never transmit completion times. Schedule
release at a fixed public slot allowing for cold setup validation, refuse a
missed slot, and use local proving and unlinkable transport. The library
does not schedule transmission or hide local timing, network identity,
wallet search, silence or cross-query inference.

Run `cargo test --release -p sparq-zk-exact -- --include-ignored` and `proof-methods/bench-routing.sh`.

## License

MIT
