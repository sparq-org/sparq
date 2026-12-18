# sparq-zk-exact

Experimental, externally unaudited, unpublished and opt-in. The engine stays independent.

## 🚀 Quickstart

Use `urn:sparq:vcq:method:exact-g16:v1` with `Request::allowed_types` set to `vec![columns::LICENCE.into()]`. Choose one to sixteen issuers with `IssuerKey::Hidden(public_key)` and one shared schema.
Set the maximum to one to four credentials and the minimum up to that maximum. For bearer use set `Checks::default()`, `trust_list: None` and `input_commitment: None`.

**Exact answers cover only the credentials the holder presents.** Omission can change absence, counts and rankings. Require `min_credentials >= 1` for negation, OPTIONAL, MINUS, groups, aggregates, slices including ORDER BY with LIMIT, and conditional or existence-valued expressions.
A positive minimum still permits selection. For completeness require an issuer-certified collection or an agreed dataset. Make the count query-visible when it matters.

```sparql
PREFIX schema: <https://schema.org/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ASK { ?driver schema:birthDate ?dob . FILTER(?dob <= "2009-05-23"^^xsd:date) }
```

Use timezone-free, positive four-digit years. Missing dates give false. Upgrade both endpoints to `algebra-bn254-v11` and recreate requests on every schema. Mixed profiles are refused before wallet selection. Rebuild setup and pins for templates affected by IRI resolution. No credential reissuance is needed. For every form and schema, omit VERSION or use `VERSION '1.1'`. The production parser receives the original bytes. Use Unicode codepoint escapes only in strings or IRI references. They refuse even in comments outside those tokens. Both delimiter nesting and algebra depth are limited to 96. ADJUST is unsupported.
For bounded VALUES tables, SAMPLE, GROUP_CONCAT and windows preserve input order within each rank. Use fresh GROUP BY aliases and omit repeated alias keys in this profile. For MIN and MAX use a bound canonical integer or boolean VALUES column, a grouping key or a direct `NUMERIC4` quantity. A read elsewhere cannot resolve a tie.
Regenerate setup, verifier pins and requests for affected aggregates, ordered releases, aliases, ordered DISTINCT, page counts and windows. Historical templates that allowed a holder-selected SAMPLE or used identity order for VALUES are incompatible.
Use `Request::explain()` again for previously stored requests. Regenerate setup, pins and requests for affected GROUP BY aliases and development templates with a folded final order that moved unbound cells. Conflicting short-circuit pattern templates refuse. Preview with `Plan::bounded(query, slots, max_results)`. Use `Plan::explain(query, slots, max_results, schema)` for operator bounds, including key bits, field equalities, repeated groups and DISTINCT width.
`Request::explain()` reports carrier bytes, a separate 128 MiB serialized setup cap and the first failure. Zero `setup_bytes` means sizing has yet to run. Registered keys give fixed size plus source length.

Use [`ClosedSelectPreview::classify`](../../skills/zk-answers/references/exact-order.md#closed-select-preview) to inspect a query for credential independence without evaluating it. This structural preview does not enable a proof method. A closed result says nothing about a credential. For [v11 folding](../../skills/zk-answers/references/exact-order.md#closed-public-patterns) on wide schemas, inspect `public_projection`, `ordinary_failure` and `work` separately.
Bounded integer overflow in addition, subtraction, multiplication, negation and ABS can produce integral doubles. Admission checks magnitude, precision and subsequent operations. Out-of-range integer casts are errors.
Wide final [string projections](../../skills/zk-answers/references/exact-order.md#final-projections) take one bound name up to 128 UTF-8 bytes or STR on a guaranteed IRI up to 256 bytes. Reversible functions reconstruct and check source identity from the released term.
AVG returns integer zero at count zero. Exhausted COALESCE is an error. `COUNT(DISTINCT *)` compares visible bindings. The default graph merges scoped triples. See [query limits and tie rules](../../skills/zk-answers/SKILL.md#exact-bounded-answers).
Read `Acceptance::select` for rows or `Acceptance::graph` and `Construct::nquads()` for graphs. Empty `@graph` extends the presentation draft. The Boolean `answer` reports nonemptiness.

## ✨ Issuance and checks

Reissue compact `LICENCE3` credentials with `columns::issue_with_times`, a dedicated Baby Jubjub key and fresh salt. For `LICWIDE3` use `columns::issue_for(columns::WIDE_SCHEMA, input, method, &key, salt, times)`. Call `Imported::import` once.
For [IRI resolution with a public BASE](../../skills/zk-answers/references/exact-order.md#relative-iris), including paths with their own authority, use `columns::REFERENCE_SCHEMA` (`IRIPATH2`). Reissue provisional `IRIPATH1` credentials and regenerate setup and verifier pins.
Issue `TEXT_SCHEMA` for [signed name views](../../skills/zk-answers/references/exact-order.md#signed-name-views), including Unicode case conversion and casts. The issuer asserts [complete projections](../../skills/merkle-credentials/SKILL.md#signed-tables). `Table::roots_only()` retains every root for ASK shortcuts.
`Width::encoding` identifies fixed-point terms, signed identities or final products. See [expression widths and product limits](../../skills/zk-answers/references/exact-order.md#terminal-products).

Use `NUMERIC_SCHEMA` for bounded payment joins and `INDEXED_SCHEMA` for fixed subject and predicate lookup. For windows projecting one scanned quantity, `NUMERIC4` authenticates the literal’s [compact index order](../../skills/zk-answers/SKILL.md#query-profile).
The parity reference uses the [canonical compact build](../../skills/zk-answers/references/exact-order.md#ordering-and-aggregates). Other builds may choose different ties. ORDER BY sets the primary ranks. On a complete release the verifier can order visible quantities within a fixed subject rank. A truncating page uses signed object order in the circuit, followed by subject when needed. For equal numeric values MIN keeps the first object and MAX the last. An observable private cut requires evidence that an ORDER BY key can vary across the input rows. Only VALUES and signed predicate pages can supply that evidence. Other predicates refuse an observable private cut. The planner counts repeated expressions once for admission, comparing their constants by RDF identity. A constant binding, equivalent IN entries or matching inclusive bounds can fix an operand. The planner combines restrictions across copies and checks numeric spellings against the issuer limits. It checks allowed and excluded `sameTerm` spellings separately from value equality and bounds. Direct signed subject orders use the issuer's full IRI key. Both rows must pass the original filters on the same example pages, including Boolean bindings and correlated lookups. For an active filter lookup the planner models one fixed-predicate triple in the default graph, optionally guarded by BOUND. A fixed unlisted predicate on the full document page has no match in these examples. Other active lookup forms can prevent admission. A lookup outside the source page cannot supply an order key. Use an independent varying key for the cut. The bounded search can miss legal pairs. Once the complete tie order check passes, `Request::explain()` distinguishes an inconclusive variation check from a missing order. Masked boolean extrema and potentially distinguishing blank keys refuse before wallet access. The planner checks every ordered release for a complete rank. Direct copies retain the scan order across transparent projections. An unresolved tie between different answers refuses before setup. A projected column that can never bind cannot distinguish ties. A guaranteed first variable in COALESCE can supply the full public sort of a single released column or pass a global count through successive aliases. Discarded branches still undergo validation. Empty `COALESCE()` gives an expression error if evaluated. DISTINCT still retains membership checks. Rebuild affected setups, pins and requests together. Set `SPARQ_EXPECT_COMPACT=1` in the compact CI test to require SPO, POS and OSP. Leave it unset for the ordinary index tests. A private SAMPLE needs a single possible member or a fixed identity. An independent SELECT inside EXISTS starts a fresh scope. Its public VALUES can supply the first eligible member unless a private condition can distinguish the rows. See [scope and filter examples](../../skills/zk-answers/references/exact-order.md#ordering-and-aggregates).
`request.subject_age(cutoff, validity_ms, accepted_snapshot_digests)?` requires one licence, one subject, one date on that subject, validity, status and holder binding. The general age ASK considers every date.
The circuit checks every selected credential including nonmatches, the minimum count and each live pair by issuer IRI and canonical graph SHA-256.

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

`urn:sparq:vcq:method:exact-g16-linkable:compact:v2` adds the salted digest and native issuer signature per credential to the hidden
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

For incoming artifacts use [ReleaseSlot::receive](../../skills/zk-answers/SKILL.md#exact-bounded-answers).
It checks public eligibility before fetching and validating inside the agreed interval. Budget for cold validation.
For local reuse `HolderCache::prefetch(vk_digest, &bytes)` keys approvals by the entire artifact digest.
Each approval remembers the last complete public request and validated plan. A fresh challenge with unchanged source,
capacities and shape reuses the local matrix comparison after request admission. The default capacity is eight artifacts. `HolderCache::with_capacity(n)` sets a
different bound with least recently used eviction. Zero disables retention. `evict(pin)` removes all approvals under that verifier
pin. Existing clones remain live. The holder checks group membership, powers, quotient relations and query vectors using its own
Libsnark reduction and independent random batches. It compares the request's local matrix digest, checks the assignment against
each row and self-verifies the three-point Groth16 proof. The extended setup and these checks require independent review.

The public input binds the request digest, domain, challenge, window, entry, key digest, policy, bounds, query constants,
canonical answer, decoded rows and compressed commitment. Derive independent bases by SHA-256 of ASCII
`sparq/exact-g16/commit/v1`, a byte index (blinder, high, low starting at zero) and big-endian u32 counter from zero. Accept
canonical big-endian y, choose smaller x, clear the cofactor and require nonidentity prime subgroup membership. Blind two dataset
hash limbs with a fresh uniform scalar. Encode little-endian y with high bit x > −x. BN254's classical strength limits active
soundness. The passive hiding target for honest proof bytes relies on fresh randomness and correct implementation.

## 📚 Exchange and disclosures

Keep the original `StoredRequest::create(template, &owner, session)?`. Read via `StoredRequest::read(bytes, issuers, &approved)?`
or `StoredRequest::read_pinned(bytes, list_bytes, &approved)?`, then `present_many(&approved, origin, &wallet, &inputs, slot,
select)`. Authenticate the origin independently. Selection authorizes local processing. Use
`service::ReleaseSlot { at, clock: &service::UtcClock, consent: &confirm }` with an absolute Unix second. Only a complete,
self-verified candidate reaches `confirm(request, evidence)`. Return true to allow disclosure. Decline with `None` before wallet
lookup. Call `verify` on the original with the owner key, domain and durable shared `AcceptOnce` store. Credit only
`Acceptance::session`. The Unix store requires private storage, flock, directory sync and an authoritative monotone clock. Draft
UTC seconds are inclusive. The comparison adapter uses one bearer and half-open windows. Companion registration under VCQ-AUT-1
remains open.

The hidden method’s target disclosure is request, answer, result kind and fact of presentation. The presentation carries the full
pinned list. Agreed commitments link exchanges. Silence or diagnostics may disclose unsupported query, checks, suite or plan, bad
encoding, request, key or policy, unavailable or invalid credentials, capacity, commitment or proof failure, withheld consent,
time window or deadline, origin mismatch, replay or store failure. Holder read, presentation and proving return only
`Error::Refused`. Keep local diagnostics private. Arkworks proving is variable-time. Schedule release at a fixed public slot
allowing for cold validation. Refuse missed deadlines. Use local proving and unlinkable transport. The service gates release on its trusted clock.
It cannot hide missed slots, external transport timing, network identity, wallet search, silence or cross-query inference.

## License

MIT
