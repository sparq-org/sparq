# sparq-vc

Experimental W3C [Data Integrity](https://www.w3.org/TR/vc-data-integrity/) `eddsa-rdfc-2022`
sign/verify over RDF triples: Ed25519 over the [RDFC-1.0](https://www.w3.org/TR/rdf-canon/)
canonical form, resolving `did:key` (`did:web` behind the `did-web` feature). Opt-in, `publish = false`.

## 🚀 Quickstart

```rust
use sparq_vc::{sign, verify, ProofConfig, SigningKey, did::DidKeyResolver};
let key = SigningKey::generate();
let did = key.did_key();
let vm = format!("{did}#{}", did.strip_prefix("did:key:").unwrap());
let proof = sign(&triples, &key, &ProofConfig::new(vm))?; // triples: &[oxrdf::Triple]
verify(&triples, &proof, &DidKeyResolver)?;
```

## ML-DSA-44 issuance and verification

The [16 June 2026 draft](https://www.w3.org/TR/2026/WD-vc-di-quantum-resistant-20260616/)
defines `mldsa44-rdfc-2024`. Use `MlDsa44SigningKey::generate()`, then
`sign_mldsa44(&triples, &key, &ProofConfig::new(key.did_key()))` and
`verify_mldsa44(&triples, &proof, &DidKeyResolver)`. The graph variants are
`sign_mldsa44_graph` and `verify_mldsa44_graph`. This research implementation
is externally unaudited. The HTTP test service remains Ed25519 only.
For a verifier-owned key table implement `sparq_vc::did::MlDsa44Resolver`.
The resolver receives the complete verification method IRI.

Both Multikey and proof value use `u`-prefixed unpadded base64url Multibase.
Only the key includes the multicodec prefix. Use
`decode_mldsa44_proof_value(&proof.proof_value)` to read the raw signature.
See the [draft vectors](tests/w3c_mldsa44_rdfc.rs). Use
`ProofConfig::with_expires` to sign an expiration time. Applications check the
time window with `check_validity(now, created, expires)`.

## ECDSA verification

Use `verify_ecdsa(&triples, &proof, &issuer_key)` for
[`ecdsa-rdfc-2019`](https://www.w3.org/TR/vc-di-ecdsa/). Resolve the SEC1
key independently for the proof's verification method. P-256 selects SHA-256
and P-384 selects SHA-384 for both RDFC blank-node labels and the two hashes
in `rdfc_hash_data`. Supply the original base58btc `proofValue`. Raw SEC1 APIs
accept compressed and uncompressed points. Use `ecdsa::compressed_p256_key`
for a P-256 Multikey payload after removing its multicodec prefix.
The Ed25519 signing, DID resolution and HTTP APIs retain their existing scope.
See the [published-vector tests](tests/w3c_ecdsa_rdfc.rs).

## ✨ Features

- Ed25519 and ML-DSA-44 issuance require `Z` or a numeric offset on each
  supplied `created` and `expires` value. The signed RDF keeps the original
  spelling and `xsd:dateTime` datatype. Readers, `ProofConfig::validate` and
  `validate_created(value)` still accept older offset-free timestamps;
  `validate_created_zoned(value)` refuses them.
- All RDFC suites use Appendix A for blank-node hashing and signature input.
  Re-sign proofs that used unescaped U+FFFE or U+FFFF in literals.
- **Status:** research-grade, not externally audited; only a typed subset of proof options is supported.
- A passing `verify` shows integrity under a key which the resolver authorized for the proof purpose — **not** that the signer is the issuer you expect, freshness, credential status, confidentiality or selective disclosure. Those checks are the caller's. `credential::issuer` reads the issuer of a credential graph and `check_validity` compares times.
- The default-off `jsonld` feature adds `jsonld::check(&document, &contexts)`, which bounds JSON-LD expansion and refuses members that expansion would drop from the signed RDF, and `jsonld::expand`, which returns the checked expansion.
- **Breaking:** `DidResolver` implementations provide `resolve_method(verification_method, proof_purpose)` in place of `resolve(&Did)`. `DidWebResolver` requires a DID URL with a fragment and reads only that method. The document must have the DID as its `id` and list the method for the purpose. The method must have the DID as its `controller` and be neither expired nor revoked. `DidKeyResolver` refuses a fragment that does not repeat the key.
- **Proof options are validated first:** `sign`, `verify` and the graph wrappers reject a non-absolute `verificationMethod`, an unsupported `proofPurpose` or an invalid `xsd:dateTime` in `created` or `expires` with `VcError::InvalidProofOption` before canonicalizing, signing or resolving a DID (`ProofConfig::validate`).
- **Breaking:** compact `proofPurpose` terms now hash as their VC v2 `@context` IRIs. Only `assertionMethod` proofs are unaffected; re-sign proofs made with the other four terms or an absolute-IRI purpose (no fallback).
- **Breaking:** the proof configuration now hashes `created` as `dcterms:created` and `cryptosuite` as a `sec:cryptosuiteString` literal, matching the W3C test vectors. Re-sign proofs made with the earlier `sec:created` / plain-literal mapping (no fallback).

## 📚 Learn more

Proof options, validation rules, compatibility notes and boundaries: [`skills/verifiable-credentials/SKILL.md`](../../skills/verifiable-credentials/SKILL.md) and the crate rustdoc (`cargo doc -p sparq-vc --open`).

## License

MIT.

## VC-API test service

The default-off `vc-api` feature adds `sparq-vc-api`, a credential issue/verify
HTTP runner, presentation verification at `POST /presentations/verify`, and `sparq_vc::api` for in-process hosts. Its issuer key is test-only
and comes from `SPARQ_VC_TEST_SEED`; JSON-LD contexts are prepared before startup.
The service converts the expanded document and proof configuration with
`sparq-jsonld` before RDFC-1.0 canonicalization. Conversion loads no remote contexts.
See [the runbook](vercel/README.md) and
[usage skill](../../skills/vc-api/SKILL.md) for configuration, W3C suite runs,
and the separate Vercel adapter. The service preserves single digests and digest
lists in `relatedResource`, including case-insensitive SRI algorithm names,
SRI digests in standard or URL-safe base64 with or without padding, and
SHA3-256 and SHA3-384 multihashes.
It checks digests against exact bytes when the resource is already in its
offline cache. Verification compares supplied
domain options as sets. The `VC-API interoperability` workflow collects W3C
suite reports from pinned suite commits and context snapshots verified against
the checked-in manifest. Direct runs require a clean sparq checkout.

Problem types and the DID document's `testOnly` context term share the namespace
`https://sparq.jeswr.org/ns/vc-api#`. Issuance and verification apply the same
jsonld.js context-document compatibility rule described in the usage skill.
