# Issuer-authenticated RDF: native V5 model

**Native model.** The local example pin identifies a guest built with the
checks for one blank proof subject and the reserved issuer predicate.
Independently approve the updated guest pin before verifying receipts.
At source `42d13fed` the optional guest was built and
executed directly, without proving (see the
[V5 guest reference](authenticated-rdf-guest.md)). A separate
[vcq adapter](vcq-authenticated-rdf-adapter.md) has passed a scoped native gate
and, at frozen source `7fe88955`, produced one independently audited genuine
receipt of this relation for one public synthetic case,
`select-bag-verifier-agreed`. Its other five tuples and its row-bound case have
not run, so the research registry lists `method:risc0-authenticated-rdf`
version 5 with `adapter_available: false`. It makes no
conformance or performance claim, is not a complete Data Integrity processor,
and is not externally audited (`sq-qhy4` is open). Treat it as research-grade
and not yet sound.
<!-- privacy-claims-allow: native model, directly executed guest and one synthetic adapter receipt; explicitly not audited -->

The detached model crate's `authenticated-rdf` feature (off by default) adds
`sparq_proved_evaluator_model::authenticated_rdf`, relation version 5. It is
separate from V1–V3 and from historical V4 work, and it leaves their requests,
encodings and APIs unchanged. It enables `graph-results` and an optional exact
`ed25519-dalek = 2.2.0` dependency (`default-features = false`, `alloc`).

## Relation

`Request` binds the query, `v3::Policy` (as `Policy::evaluation`), a
`DatasetAuthority` and a nonce. It also binds a verifier-owned table of 1–16
`AuthorizedKey { issuer, verification_method, public_key }` entries. `Policy::new(table)`
defaults to `Cryptosuite::EddsaRdfc2022`, hidden signatures and default V3 capacities.
The only mapping is `Mapping::VerifiedIssuerGraphs`. Use `Policy::with_cryptosuite`
to select `Mldsa44Rdfc2024`, `EcdsaRdfc2019` (P-256), `VcJwtEs256`,
`EcdsaSd2023`, `Bbs2023` or `EddsaSha256Merkle2026` for the
whole table. The [VCQ adapter](vcq-authenticated-rdf-adapter.md#policy-binding)
accepts hidden Ed25519 or ML-DSA-44 RDFC with listed keys. Table IRIs must be absolute
and at most 512 bytes, or 4096 for ML-DSA-44 to accommodate a Multikey DID
and its fragment. The ML-DSA-44 proof configuration limit is 8192 bytes. Verification methods must be unique. Ed25519 points
must decompress and must not have small order.

`Witness` holds only `PrivateCredentials`: 1–4 `SignedCredential { document,
proof_config, signature }` values and a salt. It has no separately supplied query
dataset. `authenticated_rdf::check_rdf_sizes` checks the count and standard
byte and statement bounds (`MAX_*` constants) before parsing selective
disclosures. V5 uses the same checks with `Cryptosuite::config_bytes()` for
the proof configuration limit. Each suite checks its own proof bytes.
`Cryptosuite::max_witness_bytes()` bounds the SDK encoding of a whole witness
in the V5 guest. Only ECDSA SD and BBS use `MAX_SD_WITNESS_BYTES`. All other
suites use `MAX_WITNESS_BYTES`. The model also checks the total expanded
document statements against `MAX_TOTAL_QUADS` before building the query dataset.

For compact JWS import with `verify_vc_jwt(compact, &policy)`. Store the
untouched base64url header in `proof_config`, the encoded payload in `document`
and the raw ES256 bytes in `signature`. The policy digest includes the fixed
[VC v2 context](../../../zk/sparql-evaluator/model/contexts/credentials-v2.jsonld).
Private evaluation repeats signature and JSON-LD checks. The protected `typ`
must be `vc+jwt`. The profile rejects `application/vc+jwt`, `aud` and `nbf`.
It type-checks `iat` without mapping it. Integer `exp` values are Unix seconds.
The model checks every expanded `validUntil` on the credential against that
instant and emits one UTC `xsd:dateTime` before canonicalization. An offset
denoting the same instant is accepted. A missing timezone or a different
instant causes refusal. The query can test expiry against an explicit cutoff.

For ECDSA SD and BBS, `signature` holds the tagged base CBOR in `evaluate`
or a derived proof in `evaluate_disclosed`. Base proofs require exactly
`mandatoryPointers == ["/issuer"]`. Derived proofs identify the signed
mandatory statements by index. See the
[issuance comparison](../../../proof-methods/README.md#one-driving-licence-across-issuance-methods)
for result coverage. `disclosed_documents` returns the commitment and verified
graphs in V5 commitment order (sorted by document hash). Use
`Cryptosuite::witness_bytes(mode)`
for the byte ceiling, including `MAX_SD_PROOF_BYTES` for tagged CBOR.
The adapter shares label generation, CBOR parsing and view verification
through `authenticated_rdf::sd`. Use the high-level entry points to check the
issuer policy and proof configuration together with those statements.

For Data Integrity the model parses both N-Quads inputs. It admits only the
default graph and rejects triple terms and directional literals. The RDFC suites
canonicalize both inputs with bounded RDFC-1.0/SHA-256. The disclosure adapters
share the per-input limits in `authenticated_rdf::RDFC_LIMITS`. Signature input uses
Appendix A, which escapes U+FFFE and U+FFFF in literals during blank-node
hashing and serialization. The Merkle suite
canonicalizes the proof configuration and checks the document in leaf order.

- **Proof configuration.** One blank node is the subject of every proof triple and carries exactly
  - `rdf:type sec:DataIntegrityProof`;
  - `sec:cryptosuite` matching the policy, typed `sec:cryptosuiteString`, including
    `eddsa-rdfc-2022`, `ecdsa-rdfc-2019`, `mldsa44-rdfc-2024` and `eddsa-sha256-merkle-2026`;
  - one IRI `sec:verificationMethod`;
  - `sec:proofPurpose sec:assertionMethod`;
  - optionally one `dcterms:created` typed `xsd:dateTime`.

  Any other option rejects, including challenge, expiration, `previousProof` and
  `proofValue`.
- **Document.** It has no `sec:proof`, `sec:proofValue` or `vcq:verifiedIssuer` predicate, exactly one
  `VerifiableCredential` node, exactly one issuer, which is an IRI, and at least one
  `credentialSubject`, both on that node. Every quad is in the default graph. The Merkle
  suite also rejects literals with code points outside the suite's portable set.
- **Authorization.** The table must contain the verification method, and the
  document issuer must equal that entry's pinned issuer.
- **Signature.** The RDFC suites use strict Ed25519, pure ML-DSA-44 or P-256 ECDSA with SHA-256
  over `SHA-256(config) || SHA-256(document)`. Use the raw signature bytes.
  P-256 RDFC supports both modes with a compressed 33-byte SEC1 key. Ed25519 uses
  32-byte keys. ML-DSA-44 takes 1312 public key bytes and 2420 signature bytes. The Merkle suite authenticates the salted root and metadata.

A valid signature alone is therefore insufficient.

Verified credentials are sorted by document hash, and duplicate canonical
documents reject. The guest places each credential in its own named graph. The
graph name is a blank node, `_:g{index}` with the zero-based sorted index. No
credential contains that node: a credential's own blank nodes are relabelled
`k{index}_…`, so a graph name never joins with credential data, and a query
cannot name one by IRI. A released graph name is relabelled by the canonical
result rules like every other blank node. The
graph `https://w3id.org/sparq/vcq#verifiedIssuers` links each graph name to the
issuer of the table entry that authenticated it via
`https://w3id.org/sparq/vcq#verifiedIssuer`. The default graph is the RDF merge
of the credential graphs, so a pattern outside `GRAPH` reads all credentials
together; a query attributes a claim to an issuer by joining `GRAPH ?g` with the
issuer graph. The capacity checks count the credentials' own quads, not the
issuer graph or the merged copy. `FILTER EXISTS` and `FILTER NOT EXISTS` are
admitted only when no blank node can reach them: no credential has one and the
query has no `GRAPH`. `authenticated_rdf::contains_graph` reports the latter, and
`authenticated_rdf::check_dataset_query` refuses the combination before evaluation.
`GROUP_CONCAT` over a variable that may hold a blank node, including any graph
name, is refused: `STR` has no value for one.

Queries follow SPARQL 1.2. An ill-typed boolean or number has no effective
boolean value, so `FILTER(!?x)` drops a row where `?x` is `"abc"^^xsd:boolean`.
A `VERSION` declaration must be `"1.2"`. `MINUS` anywhere inside
`EXISTS` or `NOT EXISTS` is refused, because the engine evaluates that combination
under the 2013 substitution reading. `DESCRIBE` and dataset clauses (`FROM`,
`FROM NAMED`) are refused, because the relation defines the dataset.
`authenticated_rdf::check_query` applies these
rules on the host and in the guest, and `authenticated_rdf::query_shape` applies
them, with the `GRAPH` rule above, to a protocol request.

Each credential's blank nodes get
their own scope, so they never join across credentials. Signed literal lexical
forms are kept, for example `"018"^^xsd:integer`. V5 sets
`QueryBudget::canonical_answers`. Comparisons in FILTER and ORDER BY use UTC
for a date or dateTime with no time zone.

## SELECT results

`authenticated_rdf::canonical_select(table, pattern, policy)` takes the engine
result, outer SELECT pattern and canonicalization limits.

- Without an outer `ORDER BY`, compare projected cells from left to right.
  Unbound comes first, then blank nodes, IRIs and literals. Within a kind
  compare canonical N-Triples with blank labels left empty. Keep duplicates.
  Rows that differ solely in blank nodes tie. Order them by where each of
  their nodes occurs in the table. Bounded RDFC-1.0 table labels break ties
  that remain between nodes occurring more than once, and a table beyond its
  limits is refused. Any other tie cannot show. This keeps the credential's
  label order out of the bag. The output byte limit always applies.
- With `ORDER BY`, keep the engine's sequence. It compares key values in
  the requested directions, then projected terms in ascending order. When
  every key ties and only blank nodes differ, the credential's own labels
  decide the order. That order is visible.
- After ordering, scan rows and then columns in projection order. Give each
  new blank node the next label starting at `_:b0`. Reuse it across the table.

On the host, `authenticated_rdf::check_select(&query, &variables, &rows)`
checks the parsed projection, unique names, row widths, canonical term
spellings, lowercase language tags and first-use labels. `SELECT *` lists
names in code-point order. The check accepts either order for rows that
differ only in blank nodes. It checks adjacent rows for
bags and for `ORDER BY` on projected variables. An expression or a hidden
key leaves only the order check to the method's evidence.
`check_select_with_method_order` leaves the order of every `ORDER BY` query to
that evidence. Use it for a method that declares its own sequence, such as the
exact method.

## Commitment and journal

The journal includes `cryptosuite`. The verifier requires the exact suite
name from its own policy as well as checking the request digest.

`dataset_commitment(&PrivateCredentials, &Policy)` first rejects a
`Policy::evaluation` outside the V3 resource and canonicalization program
ceilings, with the same rejection `validate_request` returns, before any table,
salt or credential check. It then runs the full authentication and hashes, under
a version-5 domain:

- a policy digest that frames the suite and mapping profiles, every fixed bound,
  the serialized V3 policy and the method-sorted table;
- the salt;
- a `u32` credential count;
- per sorted credential, the 32-byte document hash (the salted message for
  Merkle) followed by the 32-byte proof-configuration hash.

For an RDFC suite, the document and configuration hashes are those that the
issuer signed.

A commitment accepted under one policy cannot anchor another. Salt reuse is
publicly linkable.

`evaluate(&Witness) -> Journal { version, cryptosuite, request_digest,
dataset_commitment, provenance, result, signed_messages }`. Hidden mode leaves
`signed_messages` empty. Revealed mode publishes the method and signed message
for each credential and requires detached signature verification. `request_digest` frames every request and policy field. After receipt
verification (see the [V5 guest reference](authenticated-rdf-guest.md); one
adapter-driven genuine receipt is recorded, for one case),
`bind_journal(&journal, &expected)` checks the version, suite and request digest. For `VerifierAgreed`, it also requires the new
authenticated commitment and `Provenance::VerifierAgreedAuthenticated`. For
`HolderDeclared`, it requires `Provenance::HolderSelectedAuthenticated`. Calling
it verifies no proof.

## Not established

Neither provenance implies wallet or world completeness: a holder may omit
credentials. The model does not check:

- credential status;
- holder binding;
- validity periods;
- `created` against a clock;
- DID or controller resolution.

The table is the verifier's only trust input.

`created` accepts only a restricted lexical profile: positive four-digit years
from `0001`, whole seconds and `Z`. Other valid XML Schema 1.1 `dateTimeStamp`
values, such as year `0000`, fractions, offsets and `24:00:00`, reject as
unsupported. Malformed values reject separately. The existing temporal parser
uses XSD 1.0 year rules, so it is not reused here. Full typed proof-option
handling is left for the native VC API integration.

## Tests

The native tests use the published W3C `vc-di-eddsa` `eddsa-rdfc-2022` vector
(canonical bytes, hashes, key and signature) plus deterministic synthetic keys.

```sh
cargo test --locked --manifest-path zk/sparql-evaluator/Cargo.toml \
  -p sparq-proved-evaluator-model --features authenticated-rdf --test authenticated_rdf
cargo test --locked --manifest-path zk/sparql-evaluator/Cargo.toml \
  -p sparq-proved-evaluator-model --features authenticated-rdf --lib authenticated_rdf
```

`authenticated_rdf_dataset` covers the dataset and the credential rules for each
suite family. `authenticated_rdf_seeds` evaluates the same witnesses on fresh
threads, each with its own hash-map seeds, and requires equal journals. It also
checks that `RAND`, `UUID`, `STRUUID`, `BNODE` and `NOW` are refused.

The committed detached lock includes `ed25519-dalek` and `p256`. A native model validation
at source `8322a6ff` passed 115 tests with `authenticated-rdf`; its
default-feature (4) and `graph-results` (101) counts overlap those and are not
additive. It is separate from the `42d13fed` guest gate counts in the
[V5 guest reference](authenticated-rdf-guest.md#recorded-evidence).
