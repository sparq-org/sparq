---
name: verifiable-credentials
description: Sign and verify RDF graphs with W3C Data Integrity (mldsa44-rdfc-2024 or eddsa-rdfc-2022) and verify ecdsa-rdfc-2019 with SEC1 issuer keys or resolve did:key/did:web to an Ed25519 verification key, with the opt-in sparq-vc crate. Use when you trust the SIGNER's key but need tamper-evidence / non-repudiation over an RDF answer (audit trails, data marketplaces, journalistic provenance, agent-to-agent exchange) — the standards-interop, vetted-crypto complement to the in-circuit ZK estate (sparq-zk). Covers sign/verify (sign_graph/verify_graph), ProofConfig binding, DidKeyResolver, and the pluggable did:web DidDocumentFetcher.
license: MIT
metadata:
  version: "0.1.0"
  homepage: https://github.com/sparq-org/sparq
---

# sparq verifiable-credentials (Data Integrity)

For the research-grade, externally unaudited **answer comparison**, use
[zk-answers](../zk-answers/SKILL.md) for `verify_vc_jwt` with a pinned ES256
key, or `sd::issue` and `sd::issue_bbs` with private issuer base proofs.
These adapters live in the detached proof-methods workspace.

**`sparq-vc`** implements the W3C [Data Integrity](https://www.w3.org/TR/vc-data-integrity/)
[`eddsa-rdfc-2022`](https://www.w3.org/TR/vc-di-eddsa/) cryptosuite: **standard Ed25519**
(RFC 8032) signatures over the [RDFC-1.0](https://www.w3.org/TR/rdf-canon/) canonical form
sparq already has (`sparq-canon`), with `did:key`/`did:web` resolution.

This is the **trust-the-signer** model — the ~90% case where the consumer trusts the
signing key but needs **tamper-evidence and non-repudiation**. It is the
**standards-interoperable, vetted-crypto** complement to the ZK estate (`sparq-zk`),
whose Schnorr-over-Baby-JubJub signatures are deliberately non-interoperable.

> **Honest boundary (load-bearing).** `eddsa-rdfc-2022` is **authenticity + integrity +
> non-repudiation only** — **NOT** confidentiality, **NOT** zero-knowledge, **NOT**
> selective disclosure. It proves *who signed* and *that nothing changed*, and reveals
> the full signed content to the verifier. This surface makes **no privacy claim**.
> The [answer methods](../zk-answers/SKILL.md) handle selective disclosure
> with `ecdsa-sd-2023` and baseline `bbs-2023`. `did:key` is self-certifying (the DID *is* the key) — a stable
> identifier, not a trust anchor; `did:web`'s root of trust is whoever controls the host.

## Prerequisites

`sparq-vc` is an **opt-in, `publish = false`** workspace member — nothing in sparq's
default build depends on it. Add it as a path dependency:

```toml
sparq-vc = { path = "crates/sparq-vc" }                          # did:key + verify/sign
sparq-vc = { path = "crates/sparq-vc", features = ["did-web"] }  # + did:web resolution
```

No external toolchain is required (unlike the ZK estate's `nargo`/`bb`): Ed25519 is the
vetted [`ed25519-dalek`](https://crates.io/crates/ed25519-dalek) crate.

## Quickstart — sign then verify a graph

```rust
use sparq_vc::{sign, verify, ProofConfig, SigningKey, did::DidKeyResolver};
use oxrdf::{Triple, NamedNode, NamedOrBlankNode, Term, Literal};

// 1. A signer key. In production load the seed from a secret store, not generate().
let key = SigningKey::generate();
let did = key.did_key();                       // did:key:z6Mk… (standard Ed25519)
let vm  = format!("{did}#{}", did.strip_prefix("did:key:").unwrap());

// 2. The graph to attest.
let triples = vec![Triple::new(
    NamedOrBlankNode::NamedNode(NamedNode::new("http://ex/s").unwrap()),
    NamedNode::new("http://ex/p").unwrap(),
    Term::Literal(Literal::new_simple_literal("v")),
)];

// 3. Sign → a DataIntegrityProof bound to the RDFC-1.0 canonical form. Bind extra
//    proof options (verifier replay defence, audience) via the builder:
let cfg = ProofConfig::new(vm)
    .with_created("2026-06-22T12:00:00Z")
    .with_challenge("nonce-from-verifier");
let proof = sign(&triples, &key, &cfg).unwrap();

// 4. Verify with the offline did:key resolver — checks the Ed25519 signature AND that
//    the resolved key matches the proof's verificationMethod, fail-closed otherwise.
let verified = verify(&triples, &proof, &DidKeyResolver).unwrap();
assert_eq!(verified.verification_method, cfg.verification_method);
```

## Sign and verify an ML-DSA-44 credential

This research-grade, externally unaudited profile follows the
[Quantum-Resistant Cryptosuites FPWD](https://www.w3.org/TR/2026/WD-vc-di-quantum-resistant-20260616/).
The Ed25519 entry points remain suite-specific.

```rust
use sparq_vc::{MlDsa44SigningKey, ProofConfig, did::DidKeyResolver, sign_mldsa44, verify_mldsa44};

let key = MlDsa44SigningKey::generate();
let cfg = ProofConfig::new(key.did_key())
    .with_created("2026-06-16T12:00:00Z")
    .with_expires("2027-06-16T12:00:00Z");
let proof = sign_mldsa44(&triples, &key, &cfg)?;
let verified = verify_mldsa44(&triples, &proof, &DidKeyResolver)?;
```

Use `sign_mldsa44_graph` and `verify_mldsa44_graph` with a store graph.
`MlDsa44SigningKey::from_seed` takes a 32-byte seed. `verifying_key()`
returns the 1312 raw bytes. `did::mldsa44_multikey` prefixes them with
`90 24` (multicodec `0x1210`) and uses unpadded base64url Multibase (`u`).
Use `did::decode_mldsa44_multikey` for a Multikey. Import `did::MlDsa44Resolver`
to call `DidKeyResolver.resolve_mldsa44` on a DID. A DID fragment must repeat
the Multikey. Implement that trait for a verifier-owned key table. The
resolver receives the complete verification method IRI.
Pass the full `u`-prefixed unpadded base64url `proof.proof_value` to
`decode_mldsa44_proof_value` to obtain the raw 2420-byte signature.
`mldsa::verify` accepts an authorized raw key, the 64 bytes from
`rdfc_hash_data::<Sha256>` and the raw signature. Signing uses deterministic
pure ML-DSA with empty context. The suite constant is `MLDSA44_RDFC_2024`.

Use `ProofConfig::new` when constructing options. The added `expires` field
maps to `sec:expiration` typed as `xsd:dateTime`. Invalid lexical forms return
`ProofOptionError::Expires`. Check the clock, issuer authorization, domain
and challenge separately.

## Verify an ECDSA credential

For [`ecdsa-rdfc-2019`](https://www.w3.org/TR/vc-di-ecdsa/), resolve and authorize
the SEC1 public key for the named verification method independently. The key
selects P-256 with SHA-256 or P-384 with SHA-384. Both compressed and
uncompressed points are supported. Supply the base58btc multibase proof value
over the fixed-width `r || s` signature. Keep Ed25519 DID resolution separate.

```rust
use sparq_vc::{DataIntegrityProof, ECDSA_RDFC_2019, PROOF_TYPE, ProofConfig, verify_ecdsa};

let proof = DataIntegrityProof {
    proof_type: PROOF_TYPE.into(),
    cryptosuite: ECDSA_RDFC_2019.into(),
    config: ProofConfig::new(method).with_created(created),
    proof_value,
};
let verified = verify_ecdsa(&triples, &proof, &issuer_key)?;
```

Map the actual proof type, suite and options exactly. Check expected options
and issuer authorization as for Ed25519. `ProofConfig::to_triples(suite)`
validates the options and builds their unsigned RDF. For bridges which already
validated and hashed both graphs, `verify_ecdsa_hash_data` accepts SEC1 bytes,
configuration hash followed by document hash, and the raw signature.
Use `rdfc_hash_data::<sha2::Sha384>(&triples, &config_triples)?` for P-384
or `Sha256` for P-256. The digest selects both RDFC blank-node labeling and
the hashes over canonical bytes. `ecdsa::p256_key` accepts raw compressed
or uncompressed SEC1. For Multikey payloads and the answer methods, use
`ecdsa::compressed_p256_key` (prefix `02` or `03`) before `ecdsa::verify_p256`.
Both key parsers return a `p256::ecdsa::VerifyingKey` from `p256` 0.14.
Use `to_sec1_point(true)` to get the compressed point.

For Ed25519, ML-DSA-44 and ECDSA, `rdfc_hash_data` applies RDFC-1.0 Appendix A
to the document and proof configuration, including blank-node hashing.
Re-sign proofs that used unescaped U+FFFE or U+FFFF in literal values.

## Signing a stored graph / store

`sign_graph` / `verify_graph` take a `sparq_core::Graph` directly. They cover its default
graph only: a change in a named graph goes unnoticed, so sign each named graph on its own
(`g.named_graph(&name)`):

```rust
use sparq_core::Graph;
use sparq_vc::{sign_graph, verify_graph, ProofConfig, SigningKey, did::DidKeyResolver};

let g = Graph::load_str("<http://ex/s> <http://ex/p> \"v\" .", "ntriples").unwrap();
let key = SigningKey::generate();
let did = key.did_key();
let cfg = ProofConfig::new(format!("{did}#{}", did.strip_prefix("did:key:").unwrap()));
let proof = sign_graph(&g, &key, &cfg).unwrap();
verify_graph(&g, &proof, &DidKeyResolver).unwrap();
```

A SELECT result-set is signed the same way: materialize it as a CONSTRUCT graph (or any
canonical RDF encoding) and `sign` the triples.

## What binds, and what fails closed

For Ed25519 and P-256 the signature covers `SHA-256(canon(proofConfig)) ‖ SHA-256(canon(document))` (proof
config first, per the spec). Consequences you can rely on:

- **Isomorphism-stable.** A blank-node relabelling or triple reorder of the same graph
  canonicalizes identically, so the proof still verifies — order/labels do not matter.
- **Tamper-evident.** Any content change (one literal, one triple) ⇒ `SignatureInvalid`.
- **Config-bound.** The `ProofConfig` (verificationMethod, purpose, created, expires, domain,
  challenge) is hashed in too, so a verifier expecting a different `challenge`/`domain`
  than was signed also gets `SignatureInvalid` — replay / audience binding.
- **Key-bound.** A signature from a key other than the one the `verificationMethod`
  resolves to fails closed.

## DID resolution

`verify` calls `DidResolver::resolve_method(verification_method, proof_purpose)` with the
complete IRI. Implement it for your own key table and refuse a method that is not
authorized for the purpose. `resolve_str(method)` is the same for `assertionMethod`.

- **`did:key`** (`DidKeyResolver`, default) — offline, self-certifying. The Ed25519 key
  is encoded in the DID (`z`-base58btc over the `0xed01` multicodec). `did_key_for(&vk)`
  mints it; the resolver decodes it. **Only standard Ed25519 is accepted** — a published
  W3C `did:key` example round-trips byte-identically (regression-tested). A fragment must repeat the
  key; any other fragment is `DidError::BadKeyMaterial`.
- **`did:web`** (`DidWebResolver`, `did-web` feature) — document-fetched, host-rooted.
  Maps the DID to its `https://…/did.json` URL and reads the `publicKeyMultibase` of the
  verification method that the proof names. All of these must hold, otherwise the result
  is `DidError::NoIssuerKey`: the IRI has a fragment, the document `id` is the DID, the
  relationship of the proof purpose lists the method (by reference or embedded), one
  object has that id, its `controller` is the DID, and the time is before any `expires`
  and `revoked`. The system clock is used unless you call `.at("2026-06-01T12:00:00Z")`.
  `verification_method(method, purpose)` returns the checked JSON object for suites with
  another key encoding. A host must be a domain name with an optional `%3A` or `%3a`
  port. IP addresses and encoded `/`, `?`, `#` or `@` are `DidError::Malformed`. The HTTP fetch is a **pluggable `DidDocumentFetcher`** — this
  crate ships no HTTP client, so it forces no `reqwest`/`ureq` on anyone and stays
  offline-testable (an in-memory map is a valid fetcher).

> **Not** to be confused with `sparq-trust::did`, which resolves to a *sparq-private
> Baby-JubJub* key for the ZK scheme and rejects the standard Ed25519 `z6Mk…` form. That
> resolver is for the custom ZK estate; **this** one is the W3C-interoperable resolver.

## Scope (v1, honest)

- **Suites** include Ed25519 and ML-DSA-44 signing and verification and ECDSA verification.
  Selective disclosure belongs to the detached answer methods.
- **Inputs are RDF datasets.** `sparq-vc` operates over the RDF-dataset form of a
  credential + its proof config (exactly what RDFC-1.0 canonicalizes). Transforming a
  JSON-LD credential to RDF (context expansion) is the caller's job — e.g. via the
  engine's JSON-LD parser — to keep the lean build free of a JSON-LD context processor.
  Expansion silently drops unmapped terms, `null` values and relative types, which the
  signature then does not cover. Before you use the JSON members of a credential, enable
  the default-off `jsonld` feature and call `sparq_vc::jsonld::check(&document, &contexts)`
  with `(url, text)` pairs of the remote contexts. It refuses such documents
  (`JsonLdRefusal::Dropped`) and those over its size and depth limits, and fetches nothing.
  The signature covers the RDF, not the member names. Also compare the `@context` values
  at every level with those you expect, because another context can give a name another
  meaning. The check follows the JSON-LD that credential contexts use and refuses the rest
  (such as `@included`, index maps and `@propagate`). It accepts
  empty arrays, repeated values, `@direction` and blank node labels, none of which is
  signed, and integers beyond 2^53 in a JSON literal, which are rounded. To convert the
  document to RDF, use `sparq_vc::jsonld::expand`, which returns the expanded form it checked.
- **W3C proof-config mapping (breaking).** `created` is hashed as
  `dcterms:created` and `cryptosuite` as a `sec:cryptosuiteString`-typed literal, per
  the published [vc-di-eddsa test vectors](https://www.w3.org/TR/vc-di-eddsa/#test-vectors)
  (the published `proofValue` verifies in `crates/sparq-vc/tests/w3c_eddsa_rdfc.rs`).
  Proofs signed by earlier releases (`sec:created`, plain `cryptosuite` literal) **no
  longer verify** — there is no legacy fallback; re-sign them.
- **Typed subset only.** `ProofConfig` carries type, cryptosuite, verificationMethod,
  proofPurpose, created, expires, domain and challenge. Unknown JSON-LD proof options and
  `@context` mappings are not representable, so a caller mapping a JSON-LD `proof`
  node must reject what this subset cannot carry — nothing here validates JSON.

## Proof-option validation (runs first)

The triple and graph APIs check proof options before graph materialization,
RDFC-1.0 canonicalization, signing or DID resolution. A rejected option returns
`VcError::InvalidProofOption(ProofOptionError)`.

- **`verification_method`** — must be an absolute IRI (oxrdf/RFC 3987); hashed verbatim.
- **`proof_purpose`** — one of `SUPPORTED_PURPOSE_TERMS`, hashed as the `@id` the
  `proofPurpose` scoped context of the [VC v2 `@context`](https://www.w3.org/ns/credentials/v2)
  gives it; or, if it contains `:`, an absolute IRI hashed verbatim (never appended
  to `sec:`). Other bare terms are rejected; compact IRIs like `sec:assertionMethod`
  are not expanded — pass the full IRI from this table, which hashes like its term:

  | Term | Hashed IRI (`https://w3id.org/security#…`) |
  |---|---|
  | `assertionMethod` | `assertionMethod` |
  | `authentication` | `authenticationMethod` |
  | `capabilityDelegation` | `capabilityDelegationMethod` |
  | `capabilityInvocation` | `capabilityInvocationMethod` |
  | `keyAgreement` | `keyAgreementMethod` |

  **Breaking:** earlier releases hashed every term as `sec:<term>`. Only
  `assertionMethod` (the published W3C vector's purpose) is unaffected. Proofs made
  with the other four compact terms, or with an absolute-IRI purpose, no longer
  verify — no fallback; re-sign them. Only the `assertionMethod` configuration is
  checked against a published W3C vector; the other four rows are unit-tested
  against the `@context` text, not against published vectors.
- **`created` and `expires`** follow the XSD 1.1 calendar rules, including year
  `0000`, negative years and `24:00:00` with a zero fraction. For Ed25519 and
  ML-DSA-44 issuance, include `Z` or a numeric offset within `±14:00` on each
  supplied time, as required by [Data Integrity](https://www.w3.org/TR/vc-data-integrity/#proofs).
  The signed RDF keeps the original spelling and `xsd:dateTime` datatype.
  Verification, `ProofConfig::validate` and `sparq_vc::validate_created(value)?`
  accept legacy timestamps without an offset. Interpret those as UTC for time
  comparisons and preserve the original spelling for verification. Use
  `sparq_vc::validate_created_zoned(value)?` where a reader must refuse them, as
  the circuit query method does for `ecdsa-rdfc-2019` credentials.

```rust
use sparq_vc::{ProofConfig, ProofOptionError};

let vm = "did:key:z6MkrJVnaZkeFzdQyMZu1cgjg7k1pZZ6pvBQ7XJPt4swbTQ2";
assert!(ProofConfig::new(vm).with_created("-0004-02-29T24:00:00Z").validate().is_ok());
let bad = ProofConfig::new(vm).with_created("2023-02-29T00:00:00Z");
assert!(matches!(bad.validate(), Err(ProofOptionError::Created { .. })));
```

Validation is **lexical only**. A successful `verify` is a signature check under a key that
the resolver authorized for the purpose. It does not establish that the signer is the
issuer you expect, that purpose, `domain` or `challenge` match what you expect, that the
proof is current, nor credential status. Check those yourself on `VerifiedProof::config`:

```rust
use sparq_vc::{check_validity, credential};

let config = &verified.config;
assert_eq!(config.purpose_term(), Some("assertionMethod"));
check_validity(now, config.created.as_deref(), config.expires.as_deref())?;
// The issuer IRI of the one VerifiableCredential node, if it names exactly one.
let issuer = credential::issuer(&triples);
```

`check_validity` compares exact instants and refuses a time without an offset. The end of
the period is exclusive. For ECDSA the caller supplies and authorizes the key.

## See also

- [`zk-answers`](../zk-answers/SKILL.md) — compare Ed25519, ML-DSA-44 and ECDSA full disclosure with `ecdsa-sd-2023` and baseline `bbs-2023`. Research grade and externally unaudited.
- [`zk-query-proofs`](../zk-query-proofs/SKILL.md) — the zero-knowledge / selective-disclosure complement (in-circuit, `nargo`/`bb`).
- [`rdf-canon`](../rdf-canon/SKILL.md) — the RDFC-1.0 canonical unit the proof binds to.
- [`prov-lineage`](../prov-lineage/SKILL.md) — W3C PROV-O lineage for derived graphs.

## Credential HTTP test service

For JSON-LD credential issue/verify endpoints, enable the default-off `vc-api`
feature and follow [vc-api](../vc-api/SKILL.md). It provides an axum router and
native runner with an offline context cache; its issuer key is test-only.
The RDF library defaults remain unchanged.
