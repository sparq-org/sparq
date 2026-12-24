# sparq-merkle-suite

Research-grade, externally unaudited RDF Merkle credential suites. Internal,
`publish = false`; consuming this crate is the opt-in.

## 🚀 Quickstart

Use `sha256::{issue, verify}` for the original Ed25519/SHA-256 member, or
`poseidon::{issue, verify}` for the Schnorr/Poseidon2 member. The latter takes the
existing `sparq_zk::sig::SecretKey` and a fresh private field salt. Its canonical
proof configuration must name `schnorr-poseidon2-merkle-2026` with
`https://w3id.org/security#cryptosuite`.

Enable the default-off `sha256-salted` feature and use
`sha256_salted::{issue, verify}` for the native Ed25519/SHA-256 successor.
Its proof configuration names `eddsa-sha256-merkle-salted-2026` under the
same predicate with an `xsd:string` or `sec:cryptosuiteString` literal.
Omit `https://w3id.org/security#proofValue` from the proof configuration.
Supply a fresh, uniformly random 32-byte salt at issuance
and treat the resulting `signature || salt` bytes as private credential
material. The successor checks the 96-byte proof value and canonical Ed25519
public key encoding before canonicalizing either input. Issuance and verification
use [RDFC-1.0 Appendix A serialization](https://www.w3.org/TR/rdf-canon/#canonical-quads)
and bound each input by bytes, parsed quads and canonicalization work.
Verification also caps the document's physical line count.
The limits are listed in the
[Merkle credentials skill](../../skills/merkle-credentials/SKILL.md).

Run `cargo test -p sparq-merkle-suite` for native compatibility and constant pins.
Run `cargo test -p sparq-merkle-suite --features sha256-salted --test sha_salted`
for the successor's interoperability vectors and issuance and verification checks.
The toolchain workflow also executes the Noir library and differential witnesses.

For reproducible issuers use the seeded entry points:

```rust
use sparq_merkle_suite::poseidon;
let key = poseidon::keypair_from_seed(&[7; 32]);
let document = "<urn:subject> <urn:claim> \"example\" .\n";
let config = "<urn:proof> <https://w3id.org/security#cryptosuite> \"schnorr-poseidon2-merkle-2026\" .\n";
let credential = poseidon::issue_deterministic(document, config, &key, &[9; 32]).unwrap();
assert!(poseidon::verify(&credential, &key.public_key()));
```

The deterministic entry point is safe only if a salt seed is never reused across
different content. Keep key and salt seeds private. Key derivation hashes the
keypair label and the full seed with SHA-512, reduces into the existing scalar
field, and maps zero to one. Salt derivation uses its own label, seed, signer
coordinates and length-framed canonical document/configuration bytes. Existing
`sig::sign_deterministic` derives its nonce from the secret key and signed message.

The default-on `os-random` feature exposes `random::issue(document, config, &key)`
for fresh platform entropy, with uniform field rejection sampling. It is separate
from the pure seeded core. Build that core for the WebAssembly package with:

```sh
cargo build -p sparq-merkle-suite --target wasm32-unknown-unknown --no-default-features
```

Target-specific backend features select JavaScript entropy support required by
the existing RDF/curve dependencies. The seeded functions never call those
backends, a clock or file APIs. No dependency primitive is copied or changed.

`poseidon::term_identity(&term)` returns the key-independent RDF identity also
exposed by Noir's sealed `TermCell::identity()`. Scan, join, DISTINCT, sameTerm,
parameters and released terms use identity, with credential scope for blank nodes.
`enc` stays for commitments; value consumers keep full key checks.

## ✨ Features

Poseidon2 and the SHA successor validate built-in integer subtypes, preserve the
existing key payloads, and support timezone-free `xsd:date`. Valid timezoned dates
retain the unrepresentable class because a calendar-day ordinal cannot preserve timezone offsets and the
engine's partial order when timezone presence differs. Unrepresentable and no-key classes
never establish an order. Equal string prefixes also establish no order.
`comparison_key` returns the Poseidon2 key. The SHA successor enforces the
XSD timezone syntax for dates and date-times. Poseidon2 retains its original
timezone encoding.

The Poseidon2 member uses length-bound byte packing, strict private quad-hash
ordering, index-derived leaf salts, minimal binary trees with zero padding, and
suite/count/configuration-bound signed messages with an explicit proof-metadata frame. It reuses the existing Poseidon2
and Baby Jubjub implementations rather than maintaining another primitive body.

The frozen zkVM model retains its own SHA implementation. **Every new caller
uses this crate**; the model file is included directly only by the test oracle.
The original SHA member uses the frozen datatype profile. The successor shares
the extended comparison keys with Poseidon2 and derives leaf salts from the
issuance salt and each position in strict quad-hash order. Literal frames bind
the original RDF term along with its comparison key. The successor's quad
encoder accepts the RDFC-1.0 term profile, which excludes triple terms and
directional language-tagged literals.

`tests/sha_parity.rs` checks the actual model source against this crate over fixed
vectors and generated data, including issuance and verification. It runs in the
required `ci-fast` job. Consolidation is tracked by
[#7391](https://github.com/sparq-org/sparq/issues/7391) at the next guest re-freeze.
The model, guests, detached lockfiles and evidence remain untouched.

Proof creation and the verification-method IRI are lifted into the signed metadata
frame together with the actual verification key's Multikey literal. Native
`verify_and_open` verifies before exposing those fields. Noir's authenticated
openers return opaque cells, the derived root and exact timestamp information;
status and validity policy remain the envelope lane's responsibility. The private
Multikey codec is documented in the usage skill and design record.

The [signed table schema](../../skills/merkle-credentials/SKILL.md#signed-tables) defines public lexical limits. Reissue prior companions under `LICENCE3` or use `columns::issue_for` with `LICWIDE3`, `NUMERIC4`, `INDEXED3` or `TEXTMAP1` for larger hidden credentials. For [relative IRIs](../../skills/zk-answers/references/exact-order.md#relative-iris), issue a fresh `IRIPATH2` companion with `columns::REFERENCE_SCHEMA`. This replaces provisional `IRIPATH1`. The [column companion](../sparq-zk-exact/README.md) signs the licence graph digest, complete date column, unique subject date when available and check fields. Use `columns::issue_with_times` for proof instants. For explicit linkability use [native signatures](../../skills/merkle-credentials/SKILL.md#revealed-column-signatures). For the post-quantum exact method use [registry credentials](../../skills/merkle-credentials/SKILL.md#registry-credentials), `columns::registry`. Only the ML-DSA-44 issuer signature is post-quantum. Groth16 soundness remains classical. The stable digest and signature allow every verifier and the issuer to link presentations.

## 📚 Learn more

See [suite usage](../../skills/merkle-credentials/SKILL.md),
[cryptosuite specification](../../site/specs/zk-merkle-cryptosuite.typ),
[design decisions](../../research/noir-merkle-credential-suite.md), and the
[Noir library](../../zk/noir-query/core/README.md). Canonicalization and signature
primitives currently enter through the existing capability crates; this is an
internal suite crate, with no dependency edge from the core engine.

## License

MIT, as in the workspace.
