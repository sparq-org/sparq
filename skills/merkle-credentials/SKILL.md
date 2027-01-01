---
name: merkle-credentials
description: Issue, verify and open research-grade RDF Merkle-root credentials with the internal sparq-merkle-suite crate and zk/noir-query/core, including the revised Schnorr/Poseidon2 member, private salts and lexical comparison-key checks.
---

# Merkle credential suites

This surface is research grade and externally unaudited. It authenticates a
credential's RDF terms; it does not implement a query proof method, holder
binding, status or validity policy. Depend on `sparq-merkle-suite` explicitly;
it is unpublished and does not enter the engine's default dependency graph.

## Native issuance and verification

`poseidon::issue(document, proof_config, &secret_key, salt)` canonicalizes N-Quads
with RDFC-1.0, computes comparison keys, orders quads by their unsigned field
hashes, builds the salted tree, and signs the member's message. `salt` is a fresh
uniform BN254 field element, shared only with the holder. Reuse
`sparq_zk::sig::SecretKey` for the issuer key.

Build `proof_config` for any member with
`sparq_merkle_suite::configuration(suite, &method, created)`. Issuance and
verification accept exactly these statements about one blank node in the default
graph, and refuse any other, including an expiry or a proof value:

- `rdf:type` `sec:DataIntegrityProof`
- `sec:cryptosuite`, the member identifier typed `sec:cryptosuiteString`
- `sec:proofPurpose` `sec:assertionMethod`
- `sec:verificationMethod`, an IRI
- optionally `dcterms:created`, an `xsd:dateTime` literal with a valid date, time and
  time zone (`Z` or an offset, including `-00:00`)

Issuance canonicalizes an equivalent configuration. Verification requires the
canonical text. Only the original Ed25519/SHA-256 and Schnorr/Poseidon2 members apply MRK-62. They refuse a document literal that
contains U+0000 to U+0009, U+000B, U+000C, U+000E to U+001F, U+007F, U+FFFE or U+FFFF.

For blank-node hashing and canonical output every member uses
[RDFC-1.0 Appendix A serialization](https://www.w3.org/TR/rdf-canon/#canonical-quads).
`CANONICALIZATION_LIMITS` allows the document and the configuration each
up to 4 MiB of raw text and canonical text, 16,384 parsed quads before
deduplication, 4,000 Hash N-Degree Quads calls and 20,000 permutation steps.
Verification also caps the document at 16,384 physical lines.

For reproducible runs, call `poseidon::keypair_from_seed(&key_seed)` with a private
byte-array seed, then `poseidon::issue_deterministic(document, proof_config,
&key, &salt_seed)`. The deterministic entry point is safe only if a salt seed is
never reused across different content. For example:

```rust
use sparq_merkle_suite::poseidon;
let key = poseidon::keypair_from_seed(&[7; 32]);
let document = "<urn:subject> <urn:claim> \"example\" .\n";
let method = oxrdf::NamedNode::new("https://issuer.example/#key").unwrap();
let config = sparq_merkle_suite::configuration(
    poseidon::SCHNORR_POSEIDON2_MERKLE_2026,
    &method,
    Some("2026-01-01T00:00:00Z"),
);
let credential = poseidon::issue_deterministic(document, &config, &key, &[9; 32]).unwrap();
assert!(poseidon::verify(&credential, &key.public_key()));
```

Key derivation uses SHA-512 over `sparq-merkle-suite/keypair/v1\0` and the full
seed, reduces into the existing Baby Jubjub scalar field and maps zero to one.
Tree-salt derivation hashes `sparq-merkle-suite/tree-salt/v1\0`, the salt seed,
canonical signer coordinates, then the canonical document and configuration,
each prefixed by its unsigned big-endian byte length. The digest reduces into
the existing Noir field. Per-leaf salts and the signer nonce retain their existing
derivations; `sig::sign_deterministic` derives the nonce from the key and message.

The default-on `os-random` feature exposes `random::issue` to acquire fresh
platform entropy outside the deterministic core. Native callers use OS entropy;
WebAssembly uses its JavaScript backend. Disable the feature for the pure seeded
surface with `cargo build -p sparq-merkle-suite --target wasm32-unknown-unknown
--no-default-features`. Backend-selection dependencies support the existing RDF
and curve crates without changing their implementations. The seeded functions
perform no entropy acquisition, clock reads or file access.

`poseidon::verify(&credential, &public_key)` rechecks canonicalization, keys,
strict ordering, count, tree, configuration and signature. Treat the entire
`Credential` as private prover material. Use `credential_cells(quad, index)` for dataset cells; it derives the nonzero
blank-node scope from the fixed position. `quad_cells` instead accepts an explicit
scope for low-level encoding. Both lay out subject,
predicate, object and graph cells. Triple terms are refused.

`sha256::{encode_term, leaf, root, signed_message, issue, verify}` provides the
Ed25519/SHA-256 member, `eddsa-sha256-merkle-2026`. It uses the frozen datatype profile. Its
`SignedCredential` carries the signature followed by
the private byte salt. The detached evaluator still holds its frozen second
copy; existing vectors are parity-checked, while its key dispatch remains frozen.

Enable the default-off `sha256-salted` feature to select the native successor.
Call `sha256_salted::issue(document, proof_config, &signing_key, salt)` with a fresh,
uniformly random `[u8; 32]` from a cryptographic random source. The proof
configuration names `eddsa-sha256-merkle-salted-2026`. The issuer
canonicalizes the RDF dataset and sorts its quads by unsigned digest. It derives
private leaf salts by HMAC-SHA-256 over the suite's leaf-salt domain and each
zero-based index. Treat the resulting `SignedCredential`, including
`signature || salt`, as private credential material. Pass the whole credential
and issuer key to `sha256_salted::verify(&credential, &verifying_key)`. Each SHA
verifier accepts only its declared suite.

Successor verification checks the 96-byte proof value and canonical Ed25519
public key encoding before canonicalization.

For private tree reconstruction, `sha256_salted::quad_hash` hashes a canonical
RDFC-1.0 quad. It refuses triple terms, directional language-tagged literals and
components whose UTF-8 byte length exceeds `u32::MAX`.
`sha256_salted::root` takes the strictly increasing digests and issuance salt.
`leaf_salt` and `leaf` derive the salt and leaf at a given index.
`signed_message` binds the suite, issuance salt, exact count, root and canonical
configuration digest. Keep the unsalted quad digests and derived salts private.
Guest adoption is tracked by [#7391](https://github.com/sparq-org/sparq/issues/7391).

## Post-quantum issuer members (opt-in)

Two further members share the Schnorr member's quads, salted tree, metadata and
trust-set layout; only the issuer signature differs. Neither changes the default
member or its keys.

* `hbs::issue(document, proof_config, &mut sparq_zk::hbs::SecretKey, salt)`
  (`lms-poseidon2-merkle-2026`) signs with a stateful LMS-shaped hash-based
  signature over Poseidon2 (`sparq_zk::hbs`: Winternitz one-time keys under a
  Merkle tree, parameter set `Params::SUITE`). The key is one-time per leaf.
  `SecretKey::generate(params, seed, id, populated, reserve)` and
  `SecretKey::restore(.., next, reserve)` take a mandatory counter hook
  `reserve(id, expected, next)`: every signing call invokes it before computing
  a signature, and it must atomically compare the issuer's durable,
  rollback-protected counter with `expected` and advance it to `next`
  (`HbsError::LeafReused` on mismatch, `HbsError::Persistence` on missing state
  or an uncertain write). A restore from a stale snapshot therefore fails its
  first reservation instead of reusing a leaf; a crash after a reservation
  burns the reserved leaves. An always-`Ok` hook is for tests only.
  `sign_with_leaf` also refuses a leaf at or below the local counter.
  `populated` builds `2^populated` one-time keys and is capped at 16, so a
  `Params::SUITE` key (height 20) signs at most 65,536 messages; the remaining
  subtrees are pseudorandom roots. `hbs::verify`, `hbs::message`,
  `hbs::key_word` and `hbs::multikey` mirror the Schnorr API.
* `mldsa::issue(document, proof_config, &mldsa::SigningKey, salt)`
  (`mldsa44-poseidon2-merkle-2026`) signs the 64-byte `signing_input(message)`
  with deterministic ML-DSA-44. `mldsa::signing_key(seed)` derives a key;
  `mldsa::verify_message` is the verifier's native check of a released message.
  The Multikey carries the Poseidon2 digest of the encoded public key.
* `hbs::holder_multikey(key)` renders a hash-preimage holder key
  (`sparq_zk::hbs::holder_hash_key(secret)`) as the 65-byte `f`-prefixed
  literal the Noir opening expects.

The Noir side is `zk/compose/compose_core/src/hbs.nr` (in-circuit verifier,
vectors cross-checked by `crates/sparq-zk/tests/hbs_noir_vectors.rs`) and
`zk/noir-query/core/src/suite_pq.nr` (member openings and holder binding).
Poseidon2 is not an approved LMS hash: the construction is LMS-shaped, not a
conforming RFC 8554 implementation.

## The indexed member

`indexed::{issue, issue_deterministic, verify, signed_message, metadata, matches,
suite_id}` is the indexed revision `schnorr-poseidon2-merkle-pos-2026`
(`indexed::NAME`). See the PI member in the
[Merkle cryptosuite specification](../../site/specs/zk-merkle-cryptosuite.typ).

Build the complete proof configuration with
`sparq_merkle_suite::configuration(indexed::NAME, &method, created)`.
The ordinary and indexed members each require their own suite name, both when
issuing a credential and when verifying it. Reissue credentials signed with
a shorter configuration.

**Suite identifier.** `indexed::suite_id()` is the member's own name hashed under
the shared length-bound byte hash of the Poseidon2 member,
`hash_bytes(SUITE_DOMAIN, "schnorr-poseidon2-merkle-pos-2026")`, mirrored in Noir
as the pinned `INDEXED_SUITE_ID` and checked against the Rust value by
`crates/sparq-merkle-suite/tests/noir_pin.rs`.

Below, `P(..)` is the member's Poseidon2 field hash over the listed field
elements, in that order.

**Trees.** The primary tree is the Poseidon2 member's, unchanged: the strictly
increasing private quad hashes of the canonical document. The index tree is a
second tree over the **same** quad hashes in the P-O-S index-key order

```text
(identity(p), key(o), identity(o), identity(s), identity(g))
```

compared as unsigned 32-byte big-endian field integers. Both trees use the same
`leaf(quad_hash, salt, position) = P(LEAF_DOMAIN, quad_hash, P(SALT_DOMAIN, salt,
position))`, the same `P(NODE_DOMAIN, left, right)` node hash and the same minimal
tree with zero padding. There is **no tree discriminator in the leaf salt**: the
two trees are distinguished by their place in the signed message, not by their
leaves, and the same quad at the same position in both trees has the same leaf.

**Signed message.** One Schnorr signature over

```text
P(MESSAGE_DOMAIN, suite_id, salt, count,
  P(primary_root, index_root, issuer_digest),
  config_high, config_low, metadata_digest)
```

where `config_high`/`config_low` are the two 16-byte halves of the SHA-256 digest
of the canonical proof configuration, high half first, `metadata_digest` is the
Poseidon2 member's proof-metadata frame, and `issuer_digest` is the framed
resource digest of the single `cred:issuer` IRI. The two roots are **folded
together with the issuer digest** rather than signed as two separate message
fields, so their order is part of the member: a holder cannot present the index
root for the primary root.

**Issuance refusals**, by design and not by capacity: a quad outside the default
graph; a missing or repeated `VerifiableCredential` root; a missing or repeated
`cred:issuer` IRI on that root; a credential root with no
`cred:credentialSubject`; the reserved `vcq:verifiedIssuer` predicate; and an
object literal of the unrepresentable or floating-point comparison class. The
first of those two classes has no side of an interval; the second sorts outside
every exact class while the query language still compares it against them, so an
interval over an exact class could pass over it. A repeated index key is refused
too, though it cannot arise while two distinct terms have distinct identities.
Verification refuses a credential root with no `cred:credentialSubject` as well,
because it rebuilds the index tree to recompute the signed message.

**Timezone reading.** The legacy timezone reading of the comparison key is
reserved for the two older suite identifiers. This member admits an object
literal only where the current reading gives it the same key
(`indexed timezone reading`), so the two readings agree on everything it signs
and the index order never depends on the legacy one.

**Creation time.** Where the proof configuration carries
`dcterms:created`, its object is an `xsd:dateTime` literal whose comparison key
under the current reading carries the zoned date-time class `0x03`; anything
else is `indexed creation time`. `indexed::metadata` computes that key with the
current reading, and it is the one helper issuance and message reconstruction
take the proof metadata from. The admitted set is again one on which the two
readings agree, so the signed metadata digest does not depend on which of them a
caller applies. `metadata::from_configuration` keeps the legacy reading for the
two older identifiers.

**Interval rule.** A query interval over the index order is admitted only within
one comparison class, and only for the decimal (`0x01`) and calendar-day (`0x08`)
classes. Everything else keeps the whole predicate group as the opened run.

**Issuer assumptions.** A verifier of an opening relies on the issuer for the
index tree being sorted by that key over the **whole** signed set, exactly as it
already relies on the issuer for the signed count. The circuit checks strict
ascent only between adjacent *opened* leaves. A plan that opens its scans by
index also admits one credential per issuer across its occupied slots; a full
opening under the same profile admits two credentials only when their issuers or
their content values (the quad count and the sorted unsalted quad hashes, MRK-35)
differ, so the same quads issued twice under different tree salts are one
credential.

**Test vector.** `crates/sparq-merkle-suite/tests/indexed-vector.json` pins one
complete issuance: the canonical document and configuration, the key and issuance
seed bytes, the suite identifier, salt, count, both roots, issuer digest,
metadata digest, the signed message, and one leaf with its position and sibling
path. `the_signed_message_binds_both_roots_and_the_issuer_digest` in
`crates/sparq-merkle-suite/tests/indexed.rs` reconstructs every one of those
values from the document, configuration and seeds and compares them against that file, so the vector
cannot drift from the implementation.

`indexed::Index::build(&document, salt)` is private holder material. `root()` is
the index root, `issuer_digest()` the signed issuer digest, `offsets()` maps each
index position to its offset in the credential's quad-hash-ordered document, and
`path(position)` returns that leaf's siblings. Positions and paths stay in the
witness. The leaves are salted. The query method's openings over these trees, and what they do and
do not establish, are in the
[zk-query-proofs skill](../zk-query-proofs/SKILL.md).

## Comparison keys

`comparison_key(&literal)` returns the Poseidon2 class byte followed by its payload.
Classes for decimals, IEEE values, zoned/local date-times, booleans and strings
retain their existing payloads. Built-in integer-derived datatypes are validated
against their value spaces and use the decimal class. XML Schema defines no
additional built-in decimal-derived non-integer datatypes; unknown custom
subtypes cannot be inferred from an IRI alone and get no key.

Poseidon2 and the SHA successor share the extended date and integer subtype keys.
Timezone-free `xsd:date` with a year from `0001` through `9999` uses the calendar-day class.
Valid dates with a timezone or a year outside that range get
`UNREPRESENTABLE`. The SHA successor accepts timezone suffixes of `Z` or signed
`HH:MM` on both datatypes and assigns `NONE` to invalid literals. Poseidon2
retains its original timezone encoding for credential compatibility. Prefix keys
establish an order only when prefixes differ.
RDF term identity is key-independent: use `TermCell::identity()` in Noir and
`poseidon::term_identity(&term)` in Rust. Scan, join, DISTINCT, sameTerm,
parameters and released terms use identity; blank nodes also compare credential
scope. `enc` stays for commitments; value consumers keep full key checks.

In Noir, `suite_constants::DT_DATETIMESTAMP` identifies an
`xsd:dateTimeStamp` literal. Its Poseidon2 cell has no compact order key.
For ordering against an `xsd:dateTime` parameter, the query circuit checks
the lexical opening against the row and requires a timezone on the stamp.
Keep the opening even when the cell matches a public parameter.

## Noir constructors and openings

Import `sparq_noir_query_core` from `zk/noir-query/core`. Its `term::open_term`
takes a kind tag, bounded lexical/datatype/language bytes, comparison-key bytes
and an explicit blank-node scope. It computes every cell component. Never accept a
`TermCell` itself as an entry-point witness: call the constructor on the raw
opening first. Access components through the cell's methods. `term::padding()`
is the only canonical unbound cell; the bound default graph is distinct.

`open_lexical` binds bounded bytes and metadata to both the keyed `enc` and
key-independent `identity()`. Identity hashes the kind and the existing complete
term frame, which includes lexical, datatype and language bytes for literals.
The default graph reuses its fixed encoding; padding has zero identity. Synthetic
credential graph names reuse their dedicated key-free encoding.
`recompute_key` performs that opening and checks both class and payload. The
datatype-specialized `recompute_key_for` also
binds the opened datatype to its expected identifier, so fixed query shapes
can omit unrelated parsers. Query gadgets must require this type before reading
value semantics. Lexical capacities are compiled bounds, not truncation rules.
Use `BoundedVec<u8, L>` and canonical zero backing storage after its length.

`suite_entry::BoundedTermOpening<L, D, G>` lets generated wiring choose lexical,
datatype and language backing capacities independently. Its runtime lengths stay
witnesses. `open_bounded_cell(raw, scope)` and
`open_bounded_quads(raw_quads, scope)` delegate to the existing term constructor
and check every absent-field and backing-padding byte. The existing
`TermOpening<L>`, `open_cell` and `open_quads` remain compatible.

`term::open_key_checked(raw, scope, expected_dt)` constructs a literal directly
from a bounded raw opening and returns `KeyCheckedCell`. It shares the initial
lexical hash, constrains the opened datatype to `expected_dt`, and recomputes the
entire key before returning. Pass a fixed pinned datatype identifier, such as
`suite_constants::DT_INTEGER`, so unrelated parsers fold away. This constructor
and the recomputation functions produce checked cells only after full lexical
key recomputation. Absent and nonliteral openings refuse.

For a fixed-datatype dispatch, call
`term::open_literal_for_key_check(raw, scope)` once before the scalar branches.
It returns `OpenedLiteral<L>` with a private cell and its exact lexical vector.
`term::check_literal_key_for(opened, expected_dt)` returns `KeyCheckedCell`
after the same private datatype/key recomputation relation. Pass a fixed pinned
identifier in each arm; keep the string branch at its profile-sized bound.
`OpenedLiteral::cell()` exposes the constructed cell without claiming a key
check. The object is ABI-sealed, has no lexical setter, and must be constructed
in constrained code. `open_key_checked` delegates to this pair.

`suite::credential_root` receives validated quad cells, leaf-salt witnesses, the
private tree salt and count. It checks RDF positions, strict ordering, padding,
leaf-salt derivation and the minimal tree. Credential scope must be fixed by the
caller from the credential's dataset position. A blank-node join compares both
`identity()` and credential scope.

For authenticated queries `credential_content::digest` starts at
`Poseidon2(MS26CONT, count)` using `poseidon::CONTENT_DOMAIN` and folds
`Poseidon2(state, quad_hash)` over strictly increasing unsalted hashes
of occupied quads (MRK-35). Compare the resulting private
content digest together with the root issuer IRI. Changing the tree salt or
slot capacity preserves this identity. Keep the digest out of public inputs.

`suite::{open_credential_hidden, open_credential_revealed}` accept raw quads,
leaf-salt witnesses, salt/count/configuration, raw creation and verification-method
openings, the issuer key and a caller-fixed credential index. Hidden mode also
accepts signature/reduction witnesses and checks Schnorr. Both return an opaque
`OpenedCredential`; revealed mode requires external signature verification over
its exact `message()` using the same public key. Never witness that opaque object
or a `TermCell` directly.

`suite::{open_credential_hidden_from_quads, open_credential_revealed_from_quads}`
authenticate an internal `[[TermCell; 4]; N]` produced by constrained constructors.
Their remaining arguments follow the existing credential entry points. They share
the full tree/count/order/padding/salt and metadata relation, check blank-node scope
against the fixed dataset position, and preserve each signature mode's contract.
Opaque cells have a private empty-storage marker that prohibits ABI witnessing;
do not produce them through unconstrained hints. This seam avoids reopening quad term
bytes after construction and key checking for a profile.

For caller-selected backing bounds, use
`suite::{open_bounded_credential_hidden, open_bounded_credential_revealed}`.
Their quad cells are `BoundedTermOpening<L, D, G>`; creation and method openings
are `BoundedTermOpening<C, D, G>` and `BoundedTermOpening<V, D, G>`.
All other arguments and authenticated getters follow the existing entry points.
Runtime lengths and every padding byte remain constrained. Choose capacities
from the credential profile and emit separate credential calls directly in the
generated program. The complete opener specializes subject, predicate and graph
construction to their RDF roles; general cell/table constructors remain available
with their existing signatures and behavior.

When a few quads need a longer lexical bound, call
`suite::{open_bounded_credential_mixed_hidden, open_bounded_credential_mixed_revealed}`.
They take `S` short rows at `BoundedTermOpening<L, D, G>`, `K` long rows at
`BoundedTermOpening<LL, D, G>` and a private `long_index: [u32; K]` with `S + K = N`.
Long indices strictly increase below `N`; an unused long slot is a padding row at
the trailing indices. Short rows fill the remaining tree positions in order, so the
leaves, root and returned `OpenedCredential<N>` equal the uniform opening. A quad
too long for the short bound needs a long slot; otherwise no proof exists.

To skip term bytes, call `suite::{open_digest_credential_hidden,
open_digest_credential_revealed}` with `DigestQuadOpening` rows: subject, predicate
and graph are `ResourceDigest { bound, kind, framed }`, where `framed` is the term's
`TERM_DOMAIN` hash over its typed byte frame. The object is an `ObjectDigest`, which
adds `key`, `key_class`, `dt` and `lang`. The signed root binds `P(kind, framed, key)`,
so leaves, root and identities equal the byte opening. The key class, datatype and
language of a literal are claims: a caller that uses them MUST open the literal's
bytes with `term::open_lexical` or a query read. Non-literals carry zero metadata.

Digest rows have no capacity parameter. The query adapter
`ops_core_profile::QuadOpening` normalizes them from the generated witness;
the opening profile's object bounds apply to the expression reads.

Both fixture entry points expose the issuer-key coordinates and verifier-agreed
configuration digest halves. Hidden mode returns nothing; revealed mode releases
only the salted signed message. Raw metadata, terms, keys, count, root, salts and
signature witnesses stay private. `OpenedCredential` is internal proof state.

The signed message includes a dedicated metadata digest over the creation term,
the verification key's Multikey literal and the verification-method IRI. Those
fields are reconstructed before hashing; the full canonical configuration digest
also remains bound. `poseidon::verify_and_open` checks the signature before
returning native metadata. `metadata::from_configuration` checks the configuration's
members and reads them; it is not a verification result.
`metadata::from_configuration_with_key(configuration, suite, key_cell)` does the same
for another member. `metadata::digest(created, &key_cell, &method)` computes the
signed metadata digest alone.

The Multikey profile uses lower-case base16 Multibase and a private-use multicodec
followed by canonical big-endian coordinates. It is not a registered interoperable
key type. `metadata::{multikey, open_multikey}` and Noir
`suite_metadata::{multikey_cell, open_multikey}` use that same codec, pinned with
its byte prefix. Both reject invalid verification points through the existing
curve implementation. See the design record for the exact layout.

Use `created_at()` / `created()` for the authenticated proof creation and its exact
UTC millisecond value. Unknown/absent or unrepresentable time yields `known() ==
false`; do not substitute zero for an actual time. `credential_subject()` finds the
unique default-graph credential root, or absence. `valid_from()` / `valid_until()`
and `property(subject, predicate)` are complete singleton reads of the verified
table; duplicate values refuse. `open_time` checks the lexical opening and key
before returning a usable instant. Inclusive-start and fallback policy belong to
the envelope, which must refuse required checks on unknown creation.

`open_status_index` checks a string literal and parses only unsigned decimal
characters into `u64`; `open_status_purpose` checks the exact string
literal value. Obtain both cells from the authenticated table before opening.
`term::credential_graph(request_digest, index)` derives the synthetic graph name
under its own domain. Its blank-node scope is the fixed dataset position, as for
credential-local blank nodes, while its encoding is separate from issuer labels.
Use the literal vocabulary getters for the common credential predicates.
The complete opener derives `cell.credential()` as `credential_index + 1` for
blank nodes and zero for other kinds; use it as the envelope adapter's scope.

The frozen evaluator remains a second SHA copy. Every new caller uses the new
crate. Required-CI source inclusion checks fixed/generated encodings, keys,
leaves, trees, messages, issuance and verification. The authorized consolidation
is [#7391](https://github.com/sparq-org/sparq/issues/7391).

## Validation

Run `cargo test -p sparq-merkle-suite`, `nargo test` in the Noir core, and the
live suite test from the ZK toolchain workflow.
Run `cargo test -p sparq-merkle-suite --features sha256-salted --test sha_salted`
for the successor's checked keys, salted tree vectors and cross-edition checks.
`cargo run -p sparq-merkle-suite --example differential_vectors` emits the native
corpus; `--example noir_differential_fixtures` emits the exact wiring and raw
witnesses used by the live differential test. Each pair is checked in both
orientations with a checked literal per execution. `--example credential_abi_fixtures`
emits both-mode witness material with independently varied salts and configuration
digest halves. The live tests use the existing
fail-closed gate and execute witnesses without proving. Gate measurements are
external evidence, never constants or acceptance thresholds in this library.

Resource-only openings may use empty datatype and language backing capacities
when assembled from ABI-safe raw witnesses inside constrained code. Empty
datatype capacity excludes literals; the constructor still checks metadata and
canonical backing padding. Term identifiers and the byte encoding remain pinned.

## Experimental column companion

For the experimental exact profile call `columns::issue(nquads, method_iri,
&issuer_secret, salt)` with a dedicated issuer key and fresh random 32-byte
salt. Keep the entire `columns::Credential` private. For exact proving use
`sparq_zk_exact::Imported::import(&credential)?` once at wallet import. This
calls `columns::open` and retains the checked projection and signature inputs.
The VC root must also have type `columns::LICENCE`. The issuer signs
the selected schema and both limbs of `columns::schema_digest(columns::LICENCE)`.
The column suite uses `sparq_zk::sig::columns::{sign, verify, witness}` with
nonce tag `EXACTSN1` and challenge tag `EXACTSC1`. Reissue earlier experimental
column signatures. Other suites keep their original domains. The issuer asserts exhaustive partitioning of one default graph into
timezone-free positive four-digit xsd:date birth dates and residual claims.
See [the exact method](../../crates/sparq-zk-exact/README.md) for trust assumptions.

Use `columns::issue_with_times(nquads, method, &secret, salt, times)` to sign
`ProofTimes { created, expires }` as optional signed Unix milliseconds.
The projection also signs a separate unsalted graph digest, root validity
endpoints, the usable holder key or absence, and every status entry. Use
zoned `xsd:dateTime` endpoints with up to three fractional digits.
For binding, give the sole subject one `cred:confidenceMethod` of type
`sec:Multikey` with one `sec:publicKeyMultibase` typed `sec:multibase`.
Use `metadata::multikey` and `columns::parse_multikey` for the canonical codec.
Use at most four BitstringStatusListEntry nodes on the root. Each needs
an HTTP(S) list IRI, a decimal string index fitting u32, a revocation or
suspension string and optional integer size one. Reissue prior column credentials.
For local comparisons `columns::dataset(&[&credential], &request_digest, entry_iri)`
materializes the merged default graph, scoped credential graphs and issuer graph.

For Groth16 use `sparq_zk::sig::columns_holder::{sign,
verify, witness}` only for holder binding. The nonce and challenge domains
are `EXACTHN1` and `EXACTHC1`. The witness helper computes challenge inputs.
Check the signature separately. Regenerate holder-binding setup artifacts.

## Revealed column signatures

For the experimental, externally unaudited linkable method use
`columns::link::SigningKey::ed25519(seed)` or `SigningKey::ml_dsa44(seed)`
with an independent random secret seed. Pin `key.public_key()` separately.
Call `columns::link::issue(nquads, method, &key, salt, times)?` with fresh
secret random salt. `link::open(&credential)?` verifies and returns the
rebuilt opening and digest. Keep both private until consent.

The key words hash framed suite and raw key bytes with SHA-256. The native
signature covers SHA-256 of the suite name followed by the canonical
big-endian digest under `LINKMSG1`. Use strict Ed25519 or pure ML-DSA-44
with empty context. Each signature and digest is a stable handle. Every
presentation from that credential is linkable by any verifier and the
issuer. These are the only additional disclosures intended beyond the
[hidden method](../zk-answers/SKILL.md#exact-bounded-answers). Only the
ML-DSA-44 issuer signature is post-quantum. Groth16 soundness remains classical.

## Registry credentials

For experimental, externally unaudited `mldsa44-registry-columns-v1`, call
`columns::registry::issue(schema, nquads, method, &key, salt, times)?` with an
ML-DSA-44 `registry::SigningKey` and fresh secret 32-byte salt. It returns a
signed credential and its private `REGMSG01` message. `registry::open` rebuilds
the projection and checks the message signature.

Build a four-way Poseidon2 tree with `Registry::new(leaves)?` over up to 2^20
distinct nonzero messages. Append in order and increase the epoch below 2^53.
`registry.sign(&key, method, schema, epoch)` signs the root, size, suite, method,
schema and epoch. Give the holder the credential, signed root and
`registry.membership(message)`. Refresh the path for each new root.
`Imported::import_registry` checks both signatures and the path.

For holder binding use `registry::holder_multikey(&secret)` with a dedicated
`registry::HolderSecret::from_seed(seed)` per issuer. Only
[pseudonyms](../zk-answers/references/exact-pseudonym.md#post-quantum-method) over
several credentials need one secret for all of them. Keep the seed separate from
curve keys. `key.sign_status(&status)` signs status summaries under a context of its
own. Call it through [`Snapshot::sign_registry`](../zk-answers/references/exact-status.md).
See [post-quantum exact answers](../zk-answers/SKILL.md#post-quantum-exact-answers).

## Signed tables

Use the experimental, externally unaudited `LICENCE3` schema with
`schnorr-poseidon2-columns-v3`, `ed25519-columns-link-v3` or
`mldsa44-columns-link-v3`. The hidden and native message domains are
`EXACTMS5` and `LINKMSG2`. The table domain remains `EXACTTB2`.
Reissue companions and regenerate exact setup artifacts. Use
`columns::issue_for(columns::WIDE_SCHEMA, input, method, &key, salt, times)?`
for the larger `LICWIDE3` hidden profile. Keep `Opening::table`, `dates`,
`date_digest()` and `subject_date` private. `columns::open` rebuilds each
projection. The signed `subject_date` is zero unless there is exactly one
root subject and that subject has exactly one date. All birth dates
remain in the general date column.

`columns::capacity(schema)` gives 64 triples for compact and 256 for wide.
Use `columns::table::page_capacity(index, schema)` with `PAGES` for per-page
bounds. Under `urn:payments:`, account, amount, returned, p, q and next
allow eight triples each. Category and `https://schema.org/name` allow
sixteen each. RDF first and rest each allow eight. All triples appear on
page zero. The issuer rejects overflow and opaque literals including
custom, RDF XMLLiteral and RDF JSON datatypes. A canonical holder key on
the public key predicate has a dedicated exception.

Allow 256 bytes per IRI and 128 UTF-8 bytes each for text and language
tags. Use plain strings for the name predicate. For compact credentials
`text_limit(predicate)` further limits names and the original four
payment pages to twelve bytes. These payment pages also require IRIs of
at most thirty bytes and exclude durations. Use ground subjects and
objects for amount, returned and category under either schema.
Integers and decimals at scale eighteen must have magnitude below
`2^96` for compact or `2^123` for wide. Use at most eighteen written
fractional digits. DateTimes allow up to three fractional digits and
timezones through fourteen hours in either direction.

Every issuer must validate these rules before signing. The exact circuit
checks the numeric range and type restrictions on opened predicate pages.
The issuer still attests the RDF spellings behind hashed terms, the
correspondence between identifiers and values, and completeness of all
projections. Rebuild them from the document when importing a credential.
The issuer must enforce UTF-8 byte limits in every triple position and the
timestamp profile before signing. For the wide schemas run the shared
boundary fixtures with `cargo test -p sparq-zk-exact wide_issuers_and_importers`.

Four further issuer schemas retain the wide table and lexical capacities.
Pass the chosen schema word to `issue_for` and require that exact word
in the request. Use direct hidden keys. A credential issued for one
profile cannot be opened as another.

- `TEXT_SCHEMA` (`TEXTMAP1`) signs complete private name views in
  `Table::text`. Use `columns::issue_for` and reissue to opt in.
  `columns::text::VIEWS` gives the order of the additional roots.
  Each `View::map` unary result binds its complete RDF spelling through
  `text::identity`. A failed cast or an invalid absolute IRI yields zero.
  The other two views use `text::pack` with right and left padding to
  `WIDE_TEXT_BYTES`. The issuer attests the correspondence of every
  entry to the original page in canonical triple order. Issuance and
  import require Unicode 17.0.0. Use Rust 1.97.1 with oxrdf 0.3.3 and
  sparq-core 0.1.8. Indices 0 through 11 denote upper, lower, scalar
  length, integer, boolean, decimal, double, float, dateTime, absolute
  IRI, right-padded bytes and left-padded bytes in that order.
  Casts trim XML whitespace. Integer uses i64, Boolean accepts true,
  false, 1 and 0. Decimal requires an i128 mantissa before trimming
  zeros and keeps a decimal point and at least one fractional digit.
  Float and double retain i64 spellings. Otherwise they use XSD parsing,
  direct rounding to the target precision, uppercase exponent formatting,
  `INF`, `-INF` or `NaN`. DateTime validates with `ExactTimeline` and
  keeps its trimmed spelling. Absolute IRI uses the untrimmed input.
  Run `cargo test -p sparq-merkle-suite pinned_name_view` for fixed vectors.
  Keep the data, counts, roots and any intermediate results private.
  See [query limits](../zk-answers/references/exact-order.md#signed-name-views).
- `REFERENCE_SCHEMA` (`IRIPATH2`) signs three additional roots for
  `Table::references` over the wide name page. Issue separately for
  [BASE resolution](../zk-answers/references/exact-order.md#relative-iris).
  Reissue provisional `IRIPATH1` credentials. Each view uses the `IRIREF02`
  root domain. Each root commits to prefix selectors and suffix digests.
  The request supplies BASE, so the same signed row can yield different
  IRIs. Issuance, parsed references, BASE prefix generation and resolution
  use `sparq_core::resolve_iri_reference` with oxiri 0.2.11.
  Literal dot segments in a relative path are removed after merging, even
  when the reference supplies its own authority. Keep escaped dots intact.
  `columns::reference::Resolver::new` validates the verifier's base.
  Use `Resolver::resolve` for the native result and `candidates` for
  the public result words. Import recomputes all three views.
  `Table::roots_only` copies all schema roots without private rows.
- `NUMERIC_SCHEMA` (`NUMERIC4`) admits two rows each on the account,
  amount, p and q payment pages. Each needs an IRI subject. Accounts
  have IRI objects. The other three have integer or decimal objects.
  `table::quantity` and `table::account_iri` expose these guarantees.
  `table::ordered_subject` identifies pages whose roots also bind full
  IRI sort keys. For a validated `oxrdf::NamedNode`, use
  `table::subject_key(&iri)` to obtain the same big-endian, zero-padded
  words. It returns `None` beyond `WIDE_IRI_BYTES`.
  Amount, p and q also bind `Table::quantity_keys` for
  [numeric windows and tied ranks](../zk-answers/SKILL.md#query-profile).
  Keep both arrays private. `table::quantity_key(&literal)` returns the
  fixed `NUMERIC4` spelling key, or `None` outside the quantity domain.
  Canonical integers from zero to 1073741823 follow every other spelling
  in value order. Each key occupies `table::QUANTITY_WORDS` fields. Reissue
  earlier numeric companions and regenerate their setup artifacts.
- `INDEXED_SCHEMA` (`INDEXED3`) admits up to eight rows per subject
  and eight per predicate outside the fixed pages. `Table::signed_roots`
  appends two directory roots. The issuer attests complete consecutive
  key intervals in both indexes. A private `Directory::lookup` returns
  a `Window` with the whole predecessor group and authentication path.
  The caller proves interval containment and checks the original scan
  against every row. Keep these openings and paths private.

Every signed page covers its index, length and zero-padded rows. The issuer
asserts exhaustive coverage, comparison keys, canonical graph identity and
set semantics. `columns::table::encode` separates RDF identity, type class
and comparison value. It uses a domain-separated truncated SHA-256 of framed
N-Triples terms or reversible identities for canonical fixed-point numbers,
short text and IRIs, supported dateTimes and canonical timezone durations.
`iri_base()` starts the short IRI range. `text_id(value, tag)` joins the packed
text and language fields. Each uses up to twelve nine-bit units, one plus each
UTF-8 byte with zero padding. Use `duration(minutes)` for the timezone offset
and `columns::table::number` for computed numeric results. Keep original lexical
forms for scanned values. Local blank identities receive distinct slot scopes
during evaluation. See the [query limits](../zk-answers/SKILL.md#exact-bounded-answers).
