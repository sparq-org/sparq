# sparq-zk-exact

Experimental, externally unaudited, unpublished and opt-in. The engine stays independent.

## 🚀 Quickstart

Use `urn:sparq:vcq:method:exact-g16:v1` with `Request::allowed_types` set to `vec![columns::LICENCE.into()]` and one to sixteen
`columns::SCHEMA` issuers. Use `IssuerKey::Hidden(public_key)` for the default hidden method. Choose a maximum of one to four
credentials and a minimum up to that maximum. For bearer use set `Checks::default()`,
`trust_list: None` and `input_commitment: None`.

**Exact answers cover only the credentials the holder presents.** Omitted eligible credentials can change absence, counts and
rankings. Require `min_credentials >= 1` for negation, OPTIONAL, MINUS, groups, aggregates, slices including ORDER BY with LIMIT, and conditional or
existence-valued expressions. A positive minimum still permits selection. For completeness require an issuer-certified collection
or an agreed dataset. Use a query-visible credential count when the number matters.

```sparql
PREFIX schema: <https://schema.org/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ASK { ?driver schema:birthDate ?dob . FILTER(?dob <= "2009-05-23"^^xsd:date) }
```

The age path accepts valid timezone-free four-digit positive years. Missing dates give false.
Use `Plan::bounded(query, slots, max_results)` to preview shape and `Request::admit` for the full request.
Reissue tables under `LICENCE2` and regenerate keys for `algebra-64-bn254-v5`. Admission checks numeric, text and path bounds against the public schema.

Admission refuses subqueries in EXISTS or NOT EXISTS that mention outer variables, including unprojected ones. Plans with variable
predicates cannot use ordered comparisons, ORDER BY, MIN or MAX. Issuance rejects XSD literals outside the [table
profile](../../skills/merkle-credentials/SKILL.md#signed-tables). The default merge deduplicates scoped triples.
Slices break ties by projected term identity, which can differ from engine input order. Fresh graph blanks link to issuers in
`https://w3id.org/sparq/vcq#verifiedIssuers`. Read `Acceptance::select` for SELECT rows or `Acceptance::graph` for a
CONSTRUCT result, including an empty graph. Use `Construct::nquads()` for canonical bytes. The Boolean `answer` reports nonemptiness. See [limits and
examples](../../skills/zk-answers/SKILL.md#exact-bounded-answers).

## ✨ Issuance and checks

Call `columns::issue_with_times` with a default graph, assertion method IRI, dedicated Baby Jubjub key, fresh issuance salt and
optional instants in `ProofTimes`. The unique VC root needs the licence type, one issuer and a subject. Up to 64 triples supply
the signed table, packed dates and [fixed predicate pages](../../skills/merkle-credentials/SKILL.md#signed-tables). The signature
also binds schema, dictionary, residual header, graph digest and checks. Call `Imported::import` once. The issuer asserts complete
projection. Existing signatures cover different messages. Reissue companions and regenerate keys.

The circuit checks every selected credential, the minimum count and every live pair by issuer IRI and canonical graph SHA-256,
including credentials contributing no match.

- `TrustList::pin(url, &issuers)` encodes a compact JSON array of arrays containing suite, issuer, method and canonical Multikey
  strings. Preload the exact bytes (up to 64 KiB). Check SHA-256 before decoding.
- `validity_time` and `earliest_created` take signed Unix milliseconds. Start at validFrom or proof creation, include validUntil
  and exclude proof expiry. Freshness requires creation at or after the threshold.
- `StatusPolicy` accepts one to sixteen snapshot digests. Validate the list, minimum length and recency before pinning.
  `Snapshot::new` binds URL, purposes, uncompressed bytes and bit length up to `Snapshot::MAX_BITS`. Up to four root entries each
  require an in-range zero bit from the left. Only `allow_missing` permits no entries.
- `holder_binding: Some(vec![])` covers all issuers. A nonempty list narrows scope by issuer IRI. Require one subject and one
  Multikey confidence method. Use the dedicated holder signature domains once per distinct in-scope key. Regenerate holder-binding setup
  artifacts. Signing can be delegated.
- `Agreement::create(&[&first, &second])` fixes ordered signed messages. Put its commitment in the request. Keep its opening
  private. Selection never establishes wallet coverage.

## Opt-in linkable method

`urn:sparq:vcq:method:exact-g16-linkable:v1` adds the salted digest and native issuer signature per credential to the hidden
method's disclosure target. **Every presentation of that credential is linkable by any verifier, observer or the issuer.** The
pair is stable and transferable. Keep the salt private. ML-DSA-44 makes only the issuer signature post-quantum. Groth16 soundness
remains classical, as do the commitment and holder binding assumptions.

Use [native issuance](../../skills/merkle-credentials/SKILL.md#revealed-column-signatures) with Ed25519 or ML-DSA-44. Pin one
issuer and method with `IssuerKey::Linkable(key)`, no trust list and equal positive minimum and maximum. The draft request
explicitly carries the method, scheme and revealed mode. Generate a separate setup per linkable shape. Both native schemes use
that same circuit. Use `Imported::import_linkable` and opt in with `Inputs { allow_linkable: true, ..Default::default() }` for
`present_many`. Default inputs refuse. Neither method falls back to the other.

The proof value appends each big-endian field digest and fixed-width signature in increasing digest order. Agreements use the same
order. The verifier checks each signature and binds the exact pairs to the request. The circuit folds the recomputed digests into
the public input and retains the fresh dataset commitment, all requested checks and the same holder setup validation.

## Setup and trust model

Use `Setup::generate_for(&request)` per shape and retain `setup.verifier()?`. The artifact contains the public template query.
Vary constants only within the same access plan. Publish only `setup.encode()`. For `VerifierKey::register_own`, keep a separate
SHA-256 pin of the entire artifact. Only use your own setup or an exclusively trusted registry. Never reuse another verifier's
key. Isolate setup and destroy secrets including temporary copies and crash dumps. Soundness assumes honest generation and
destruction. The generator could simulate proofs, limiting third-party evidence to parties trusting that generator.

Fetch before wallet access, even on cache hits. Use `HolderCache::prefetch(vk_digest, &bytes)`. The cache keeps one validated
artifact for each of up to eight shapes. Further shapes are validated without retention. A unique verifier key can identify a
returning cache by latency or refusal. Use identical fetch behavior or a common public key log. Randomized setup needs a holder
validation route in EstablishKey and CIRC-28. The holder checks canonical group membership, power and quotient relations and query
vectors against its own Libsnark reduction using fresh independent random batches. This adaptation of
[Fuchsbauer](https://iacr.org/archive/pkc2018/10770155/10770155.pdf) and [Abdolmaleki et al.](https://eprint.iacr.org/2017/599)
requires review. The holder self-verifies plain arkworks Groth16 proofs under the pinned key with a strict three-point codec.

The public input binds the request digest, domain, challenge, window, entry, key digest, policy, bounds, query constants,
canonical answer, decoded rows and compressed commitment. Derive independent bases by SHA-256 of ASCII
`sparq/exact-g16/commit/v1`, a byte index (blinder, high, low starting at zero) and big-endian u32 counter from zero. Accept
canonical big-endian y, choose smaller x, clear the cofactor and require nonidentity prime subgroup membership. Blind two dataset
hash limbs with a fresh uniform scalar. Encode little-endian y with high bit x > −x. BN254's classical strength limits active
soundness. The passive hiding target for honest proof bytes relies on fresh randomness and correct implementation.

## 📚 Exchange and disclosures

Keep the original `StoredRequest::create(template, &owner, session)?`. Read via `StoredRequest::read(bytes, issuers, &approved)?`
or `StoredRequest::read_pinned(bytes, list_bytes, &approved)?`, then `present_many(&approved, origin, &wallet, &inputs, now,
consent)`. Supply the authenticated transport origin independently. `Inputs` holds only local holder keys, snapshots, any
agreement and local disclosure policy. Consent returns `Some(indices)` for the requested result or `None` to decline before wallet
lookup. Call `verify` on the original with the owner key, domain and durable shared `AcceptOnce` store. Credit only
`Acceptance::session`. The Unix store requires private storage, flock, directory sync and an authoritative monotone clock. Draft
UTC seconds are inclusive. The comparison adapter uses one bearer and half-open windows. Companion registration under VCQ-AUT-1
remains open.

The hidden method’s target disclosure is request, answer, result kind and fact of presentation. The presentation carries the full
pinned list. Agreed commitments link exchanges. Silence or diagnostics may disclose unsupported query, checks, suite or plan, bad
encoding, request, key or policy, unavailable or invalid credentials, capacity, commitment or proof failure, withheld consent,
time window or deadline, origin mismatch, replay or store failure. Holder read, presentation and proving return only
`Error::Refused`. Keep local diagnostics private. Arkworks proving is variable-time. Schedule release at a fixed public slot
allowing for cold validation. Refuse missed deadlines. Use local proving and unlinkable transport. The library does not schedule
release or hide timing, network identity, wallet search, silence or cross-query inference.

## License

MIT
