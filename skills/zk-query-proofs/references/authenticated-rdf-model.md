# Issuer-authenticated RDF: native V6 model

Build and independently pin the V6 guest to enforce the single blank proof
subject and reserved issuer predicate checks in a receipt.

**Historical V5 evidence.** At source `42d13fed` the earlier guest was built and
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
`sparq_proved_evaluator_model::authenticated_rdf`, relation version 6. It is
separate from V1–V3 and from historical V4 work, and it leaves their requests,
encodings and APIs unchanged. It enables `graph-results` and an optional exact
`ed25519-dalek = 2.2.0` dependency (`default-features = false`, `alloc`).

## Relation

`Request` binds the V3 query, `v3::Policy` (as `Policy::evaluation`), a
`DatasetAuthority` and a nonce. It also binds a verifier-owned table of 1–16
`AuthorizedKey { issuer, verification_method, public_key }` entries. `Policy::new(table)`
defaults to `Cryptosuite::EddsaRdfc2022`, hidden signatures and default V3 capacities.
The mapping is `Mapping::ScopedCanonicalUnion`. Use `Policy::with_cryptosuite`
to select `EcdsaRdfc2019` (hidden P-256) or `EddsaSha256Merkle2026` for the
whole table. The [VCQ adapter](vcq-authenticated-rdf-adapter.md#policy-binding)
accepts only hidden Ed25519 RDFC with listed keys. Table IRIs must be absolute
and at most 512 bytes. Verification methods must be unique. Ed25519 points
must decompress and must not have small order.

`Witness` holds only `PrivateCredentials`: 1–4 `SignedCredential { document,
proof_config, signature }` values and a salt. It has no separately supplied query
dataset. `authenticated_rdf::check_rdf_sizes` checks the count and the byte
and statement bounds (`MAX_*` constants) before parsing. The same check applies
to selective disclosure. Each suite checks its own proof bytes.
`MAX_WITNESS_BYTES` is the separate V6 guest's raw input bound over the SDK
encoding of a whole witness; the model's own checks never read it.

For each credential, the model parses both N-Quads inputs. It admits only the
default graph and rejects triple terms and directional literals. The RDFC suites
canonicalize both inputs with bounded RDFC-1.0/SHA-256. The disclosure adapters
share the per-input limits in `authenticated_rdf::RDFC_LIMITS`. Signature input uses
Appendix A, which escapes U+FFFE and U+FFFF in literals during blank-node
hashing and serialization. The Merkle suite
canonicalizes the proof configuration and checks the document in leaf order.

- **Proof configuration.** One blank node is the subject of every proof triple and carries exactly
  - `rdf:type sec:DataIntegrityProof`;
  - `sec:cryptosuite` matching the policy, typed `sec:cryptosuiteString`, including
    `eddsa-rdfc-2022`, `ecdsa-rdfc-2019` and `eddsa-sha256-merkle-2026`;
  - one IRI `sec:verificationMethod`;
  - `sec:proofPurpose sec:assertionMethod`;
  - optionally one `dcterms:created` typed `xsd:dateTime`.

  Any other option rejects, including challenge, expiration, `previousProof` and
  `proofValue`.
- **Document.** It has no `sec:proof`, `sec:proofValue` or `vcq:verifiedIssuer` predicate, exactly one
  `VerifiableCredential` node, and exactly one IRI issuer.
- **Authorization.** The table must contain the verification method, and the
  document issuer must equal that entry's pinned issuer.
- **Signature.** The RDFC suites use strict Ed25519 or P-256 ECDSA with SHA-256
  over `SHA-256(config) || SHA-256(document)`. Use the raw signature bytes.
  P-256 requires hidden mode and a compressed 33-byte SEC1 key. Ed25519 uses
  32-byte keys. The Merkle suite authenticates the salted root and metadata.

A valid signature alone is therefore insufficient.

Verified credentials are sorted by document hash, or by salted signed message
for the Merkle suite. Duplicate documents reject. The default graph deduplicates
the merged claims. Each credential retains the same claims in a named graph
with a synthetic blank name derived from the V6 request digest and the
credential's sorted position. Claim blank nodes keep their own credential scope
in both views. Signed literal lexical forms are kept, for example
`"018"^^xsd:integer`.

The reserved graph `<https://w3id.org/sparq/vcq#verifiedIssuers>` contains one
`<https://w3id.org/sparq/vcq#verifiedIssuer>` triple per credential. The subject
is the credential graph name and the object is the issuer authorized by the
policy table. Signed document quads using that predicate or naming a source graph
are refused. The reserved graph IRI can also occur as an ordinary RDF term.

Source byte and quad limits apply once to the signed claim input. The derived
catalogue is bounded by the credential limit plus the reserved graph. V6 reuses
the V3 result encoding and query budget. The V6 request version and digest
domain bind the named-graph mapping, and the journal carries the same version.
The V5 source commitment format still binds the signed documents and policy.

`query_shape` admits supported SELECT, ASK and CONSTRUCT queries under the
static V6 profile. It rejects DESCRIBE and dataset clauses. Evaluation also
checks restrictions that depend on the input claims.

## Commitment and journal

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

The source commitment and canonical claim bytes retain the V5 encoding even when
Appendix A changes a label or literal escape in the RDFC signature input.

A commitment accepted under one policy cannot anchor another. Salt reuse is
publicly linkable.

`evaluate(&Witness) -> Journal { version, request_digest, dataset_commitment,
provenance, result, signed_messages }`. In hidden mode the message list is empty.
Revealed mode publishes one message and verification method per credential. `request_digest` frames every request and policy field. After receipt
verification (see the [guest reference](authenticated-rdf-guest.md)),
`bind_journal(&journal, &expected)` checks the version and request digest. For `VerifierAgreed`, it also requires the new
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

The committed detached lock includes `ed25519-dalek` and `p256`. A native model validation
at source `8322a6ff` passed 115 tests with `authenticated-rdf`; its
default-feature (4) and `graph-results` (101) counts overlap those and are not
additive. It is separate from the `42d13fed` guest gate counts in the
[V5 guest reference](authenticated-rdf-guest.md#recorded-evidence).
