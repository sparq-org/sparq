# sparq-zk-exact

Experimental, externally unaudited, unpublished and opt-in. The engine stays independent.

## 🚀 Quickstart

Use `urn:sparq:vcq:method:exact-g16:v2` with `Request::allowed_types` set to `vec![columns::LICENCE.into()]` and one to sixteen issuers sharing one signed schema. Use `IssuerKey::Hidden(public_key)` for the default hidden method. Choose a maximum of one to four credentials and a minimum up to that maximum. For bearer use set `Checks::default()`, `trust_list: None` and `input_commitment: None`.

**Exact answers cover only the credentials the holder presents.** Omitted eligible credentials can change absence, counts and rankings. Require `min_credentials >= 1` for negation, OPTIONAL, MINUS, groups, aggregates, slices including ORDER BY with LIMIT, and conditional or existence-valued expressions. A positive minimum still permits selection. For completeness, require an issuer-certified collection or an agreed dataset. Use a query-visible credential count when the number matters.

```sparql
PREFIX schema: <https://schema.org/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ASK { ?driver schema:birthDate ?dob . FILTER(?dob <= "2009-05-23"^^xsd:date) }
```

Use timezone-free, positive four-digit years. Missing dates give false. For every form and schema, omit VERSION or use `VERSION '1.2'`. The method evaluates every query under SPARQL 1.2, where a language-tagged string has no Boolean value. The production parser receives the original bytes. The parser rejects Unicode codepoint escapes outside strings and IRI references, even in comments. Both delimiter nesting and algebra depth are limited to 96. ADJUST is unsupported.

Set `max_results` before setup. The shape reserves `min(live_bound, max_results)` rows, at most 256. Every live occurrence counts and must appear exactly once. Excess rows give the holder `Error::TooManyRows` before consent.

Read `Plan::conditions()` or `Plan::explain(query, slots, max_results, schema).conditions`. Set `request.checks.conditions` to exactly that list before `Setup::generate_for`. The [data conditions](../../skills/zk-answers/references/exact-queries.md#data-conditions) are `few-rows`, `no-blank-key`, `short-iri`, `short-text` and `total-range`, in that order. An empty list omits `dataConditions`. For a nonempty list use `Inputs { allow_conditions: true, ..Default::default() }` with `prove_many` or `present_many`.
A presentation shows that the data met the listed conditions, and a refusal can mean that it did not. The verifier must therefore name the conditions in the request, and the consent callback receives the proved list in `Evidence::conditions`.

`Plan::explain(query, slots, max_results, schema)` reports operator bounds. Release work charges switches times words moved plus public cells. Key bits, repeated comparisons and the 128 MiB serialized setup cap still apply. `Request::explain()` adds carrier bytes and setup sizing. Zero `setup_bytes` means unmeasured. Temporary memory can exceed this cap. A registered key supplies the fixed size plus the query source length. Use `Plan::bounded(query, slots, max_results)` for a compact preview. Production synthesis rejects instance outlining. Key generation checks finalized dimensions.

When `public_tail` is set, both endpoints derive the split from the query. The circuit proves the projected core bag. The verifier recovers it from the answer, evaluates final expressions and unsliced ORDER BY with `sparq_engine`, and checks the entire result. Only deterministic row expressions reading projected, blank-free columns qualify. Equal keys must imply equal rows. DISTINCT, grouping, HAVING and cuts stay in the circuit. For example, `SELECT ?v (UCASE(?v) AS ?out) { ?s <https://schema.org/name> ?v }` releases its input. Omitting `?v` prevents this split. Native work shares the admission budget. Use plain variable keys covering all bound core columns for public ordering, including long IRIs. A public sort cannot replace a private cut or settle ambiguous numeric spellings.

[`ClosedSelectPreview::classify`](../../skills/zk-answers/references/exact-order.md#closed-select-preview) checks credential independence structurally. Closed answers say nothing about credentials. For [closed SELECT folding](../../skills/zk-answers/references/exact-order.md#closed-public-patterns), inspect `public_projection`, `ordinary_failure` and `work`.
Bounded integer overflow in addition, subtraction, multiplication, negation and ABS can produce integral doubles. Admission checks magnitude, precision and subsequent operations. Out-of-range integer casts are errors. Wide final [string projections](../../skills/zk-answers/references/exact-order.md#final-projections) take one bound name up to 128 UTF-8 bytes or STR on a guaranteed IRI up to 256 bytes. Reversible functions reconstruct and check source identity from the released term.
With `total-range`, SUM and AVG check the exact total before division. The native engine can round differently if an intermediate integer sum overflows. AVG returns integer zero at count zero. Exhausted COALESCE is an error. `COUNT(DISTINCT *)` compares visible bindings. The default graph merges scoped triples. See [query limits and tie rules](../../skills/zk-answers/SKILL.md#exact-bounded-answers). Read `Acceptance::select` for rows or `Acceptance::graph` and `Construct::nquads()` for graphs. An empty `@graph` array extends the presentation draft. The Boolean `answer` reports nonemptiness.

## ✨ Issuance and checks

Reissue compact `LICENCE3` credentials with `columns::issue_with_times`, a dedicated Baby Jubjub key and fresh salt. For `LICWIDE3` use `columns::issue_for(columns::WIDE_SCHEMA, input, method, &key, salt, times)`. Call `Imported::import` once.
For [IRI resolution with a public BASE](../../skills/zk-answers/references/exact-order.md#relative-iris), including paths with their own authority, use `columns::REFERENCE_SCHEMA` (`IRIPATH2`). Reissue provisional `IRIPATH1` credentials and regenerate setup and verifier pins.
Use `columns::TEXT_SCHEMA` for [signed name views](../../skills/zk-answers/references/exact-order.md#signed-name-views), including Unicode case conversion and casts. Reissue to add these private views. The issuer asserts [complete projections](../../skills/merkle-credentials/SKILL.md#signed-tables). `Table::roots_only()` retains every root for ASK shortcuts.
`Width::encoding` identifies fixed-point terms, signed identities or final products. See [expression widths and product limits](../../skills/zk-answers/references/exact-order.md#terminal-products).

Use `NUMERIC_SCHEMA` for bounded payment joins and `INDEXED_SCHEMA` for fixed subject and predicate lookup. For windows projecting one scanned quantity, `NUMERIC4` authenticates the literal’s [compact index order](../../skills/zk-answers/SKILL.md#query-profile).
The [canonical compact build](../../skills/zk-answers/references/exact-order.md#ordering-and-aggregates) defines the reference scan order. Other index sets can visit tied terms in a different order. Use unique ORDER BY keys for portability. Set `SPARQ_EXPECT_COMPACT=1` in the compact CI test to require SPO, POS and OSP. Leave it unset for ordinary index tests.

- Private ORDER BY carries ranks with rows. DISTINCT keeps the first complete rank, including hidden keys. A cut needs a complete order and a key whose value can vary. See the [scope, tie and filter rules](../../skills/zk-answers/references/exact-order.md#ordering-and-aggregates). Potentially distinguishing blank keys require `no-blank-key`.
- A direct signed subject key can use the full IRI with one credential. A complete release can order visible terms at the verifier. Private comparisons otherwise need short IRIs. Admission and setup require issuer IRIs to fit 256 bytes.
- Use MIN and MAX on grouping keys, eligible VALUES columns, direct `NUMERIC4` quantities or unambiguous IRI and name scans. Equal quantities keep the first minimum and last maximum. SAMPLE and GROUP_CONCAT still require a determined choice or input order.

`request.subject_age(cutoff, validity_ms, accepted_snapshot_digests)?` requires one licence, one subject, one date on that subject, validity, status and holder binding. The general age ASK considers every date. The circuit checks every selected credential, the minimum count and every live pair by issuer IRI and canonical graph SHA-256, including credentials contributing no match.

- `TrustList::pin(url, &issuers)` encodes a compact JSON array of arrays containing suite, issuer, method and key for compact `LICENCE3`. A registry row writes the raw ML-DSA key in multibase `u` and adds the epoch, size, root and root signature. Preload the exact bytes (up to 64 KiB, or 128 KiB with registry rows). Check SHA-256 before decoding.
- `validity_time` and `earliest_created` take signed Unix milliseconds. Start at validFrom or proof creation, include validUntil and exclude proof expiry. Freshness requires creation at or after the threshold.
- `StatusPolicy` accepts one to sixteen snapshot digests. Validate the list, minimum length and recency before pinning. `Snapshot::new` binds URL, purposes, uncompressed bytes and bit length up to `Snapshot::MAX_BITS`. Up to four root entries each require an in-range zero bit from the left. Only `allow_missing` permits no entries in this policy.
- For [issuer-signed lists](../../skills/zk-answers/references/exact-status.md), set `checks.signed_status` with the maximum age in seconds and ordered summaries. Leave `status` and `input_commitment` absent and use hidden keys. Include revocation for every issuer. For the same query shape, reuse the revocation-only setup as lists grow or new lists open. Replace every signed-status setup from an earlier build and upgrade both endpoints together. **If an issuer signs both revocation and suspension, supply both summaries.** Each selected credential must have a revocation entry. Every entry must be clear at its signed instant. Later revocations count from the next summary. Everyone sees the eligible lists and learns that each selected credential qualifies. The proof hides the index and the choice among lists and issuers. A single named list can identify the cohort, and the holder hides only among its issued clear entries (`Snapshot::clear` gives an upper bound). Show the lists to the holder before selection. Distribute the same whole lists to all holders without per-index requests.
- `holder_binding: Some(vec![])` covers all issuers. A nonempty list narrows scope by issuer IRI. Every entry must name an issuer in the request, or the request is refused. Require one subject and one Multikey confidence method. For Groth16 use the dedicated holder signature domains once per distinct in-scope key and regenerate holder-binding setup artifacts. Signing can be delegated.
- [Per-verifier pseudonyms](../../skills/zk-answers/references/exact-pseudonym.md) replace the holder signature with `checks.pseudonym` and wallet opt-in via `Inputs.choose_use`. Repeated uses of the same index, domain, label and holder key are linkable. Issuers must enforce one key per person. A replacement key gives new pseudonyms. **With Baby Jubjub keys this is not post-quantum.** Anyone able to compute the discrete logarithm of the signed public key can recover the holder secret and derive every pseudonym.
- `Agreement::create(&[&first, &second])` fixes ordered signed messages. Put its commitment in the request. Keep its opening private. Selection never establishes wallet coverage.

## Opt-in linkable method

`urn:sparq:vcq:method:exact-g16-linkable:compact:v3` adds the salted digest and native issuer signature per credential to the hidden method's disclosure target. **Every presentation of that credential is linkable by any verifier, observer or the issuer.** The pair is stable and transferable. Keep the salt private. ML-DSA-44 makes only the issuer signature post-quantum. Groth16 soundness remains classical, as do the commitment and holder binding assumptions.

Use [native issuance](../../skills/merkle-credentials/SKILL.md#revealed-column-signatures) with Ed25519 or ML-DSA-44. Pin one issuer and method with `IssuerKey::Linkable(key)`, no trust list and equal positive minimum and maximum.
The draft request explicitly carries the method, scheme and revealed mode. Generate a separate setup per linkable shape. Both native schemes use that same circuit. Use `Imported::import_linkable` and opt in with `Inputs { allow_linkable: true, ..Default::default() }` for `present_many`. Default inputs refuse. Neither method falls back to the other.

The proof value appends each big-endian field digest and fixed-width signature in increasing digest order. Agreements use the same order. The verifier checks each signature and binds the exact pairs to the request. The circuit compares the recomputed digests with one public input per slot and retains the fresh dataset commitment, all requested checks and the same holder setup validation.

## Post-quantum method

`urn:sparq:vcq:method:exact-whir:v1` proves the same exact relation without Groth16 and without Baby Jubjub issuer signatures. Soundness and zero knowledge rest on hash functions only: a blinded Spartan sumcheck and a hiding WHIR commitment ([`sparq-whir`](../sparq-whir/README.md)) in the Johnson-bound regime. The zero knowledge of masked WHIR rests on its library's analysis, without a published proof. There is no setup: holder and verifier each compile the request shape, and the verification key is a digest of those matrices and the proof parameters.

Each issuer is an ML-DSA-44 key with a signed Poseidon2 registry root (`IssuerKey::Registry { key, root }`). The verifier checks the root signature natively. Each live slot proves membership of its private credential message under one listed root, so no signature is revealed and presentations do not link beyond the leaves under that root. The dataset commitment is a Poseidon2 hash with a uniform field blinder. Holder binding uses a hash holder key (`registry::holder_multikey` of a `registry::HolderSecret`, passed in `Inputs::holder_secrets`); the proof shows knowledge of its preimage. Never derive that secret from a discrete-log key. Each signed root attests its leaf count; the holder must set `Inputs::min_registry`, the smallest anonymity set it accepts, and proving is refused while it is zero. The count is the issuer's claim: an issuer can add leaves that belong to nobody. Reusable agreements use `Agreement::create_pq` and trust lists use `StoredRequest::read_pinned_pq`; neither kind mixes with its classic counterpart. Linkable suites are refused.

Data conditions, signed status and pseudonyms work as in the hidden method, with the same request members and wallet opt-ins. Sign a status summary with `Snapshot::sign_registry` and the issuer's ML-DSA key. It names the issuer, method and schema, so it stays valid when the registry root changes. A pseudonym is a Poseidon2 hash of the holder secret, so all selected credentials need the same hash holder key. The method needs `few-rows` for fewer queries, because its table hashes are cheaper. Read the list of its own request from `Request::explain().conditions`.

Issue with `columns::registry::issue`, build a `Registry`, sign its root and hand the holder a `Membership`. The holder calls `Imported::import_registry`. Use `StoredRequest::create_pq`, `read_pq`, `present_pq` and `verify_pq`, with `restore_pq` for a verifier that saved its request, or `pq::prove` and `pq::verify` directly. Proofs have one fixed length per shape. They are much larger than Groth16 proofs. Set `max_bytes` to at least `Request::explain().encoded_bytes`; `1 << 20`, the largest presentation, covers every request. Both methods refuse circuits above the same size limit, before expanding any row. Compiled shapes stay in a process-wide cache, keyed by query and parameters and bounded by count and size. A later request of a cached shape is answered faster, so its timing can reveal that the holder handled that query before. Call `pq::forget_keys()` after each request if that matters. Holder and verifier also run on `wasm32-unknown-unknown`, on the calling thread, and derive the same keys as native builds, so proofs cross between them. The host supplies its own `ReleaseClock` and `AcceptOnce`: `UtcClock` needs a system clock and `DirectoryStore` a Unix file system. [`sparq-zk-exact-wasm`](../sparq-zk-exact-wasm/README.md) binds this method to JavaScript; no npm package wraps it yet.

## Setup and trust model

Upgrade both endpoints to `algebra-bn254-v16`. Regenerate pre-v16 setup, pins and stored requests. Method IDs, signed columns and issuer signatures are unchanged. The statement binds the profile, query, request bounds and full answer. Local validation checks the actual matrices, including the profile coefficient on the answer check.

Run `Request::explain()` for each schema. Pin the compiler revision, artifact and verifier key in trusted configuration. Check the revision before `ReleaseSlot::receive` because setup omits it. This call rejects earlier profiles before download and validates the artifact. `Incoming` takes only the verifier key pin. Compare the artifact SHA-256 with its trusted digest inside `fetch` before returning bytes.
Use `Setup::generate_for(&request)` per shape and retain `setup.verifier()?`. The artifact contains the public template query. Vary constants only within the same access plan. Publish only `setup.encode()`.
For `VerifierKey::register_own`, keep a separate SHA-256 pin of the entire artifact. Only use your own setup or an exclusively trusted registry. Never reuse another verifier's key.
Fixed-base setup uses variable-time table lookups indexed by secret scalars. Isolate setup and destroy secrets including temporary copies and crash dumps. Field and polynomial helpers can leave temporary values in allocator memory. Soundness assumes honest generation and destruction. The generator could simulate proofs, limiting third-party evidence to parties trusting that generator.

For incoming artifacts use [ReleaseSlot::receive](../../skills/zk-answers/SKILL.md#exact-bounded-answers). It checks public eligibility before fetching and validating inside the agreed interval. Budget for cold validation.
For local reuse `HolderCache::prefetch(vk_digest, &bytes)` looks up the digest of the entire setup. On a miss it checks the supplied verifier pin against the compressed verifier key after parsing the setup header and before decoding points. A mismatch returns `Error::Key`. A match still requires full decoding, a pin check on the decoded key and local validation. If you have request bytes, call `StoredRequest::check_profile(bytes)?` before retrieval or prefetch. It checks the size limit, exact compact JSON round trip, `QueryRequest` type and a single exact proof method with the current profile. Duplicate members fail this check. Use compact JSON with object keys recursively sorted as in RFC 8785 (by UTF-16 code units), including inside arrays. Keep array order and duplicates in result rows. This rule also covers RDF JSON parameters, SELECT statement inputs and presentations, even with `serde_json/preserve_order`. Recreate any insertion-ordered requests with `StoredRequest::create` and produce fresh presentations. Reordering an old request by hand can leave a stale digest. After approval, always use `StoredRequest::read` or `read_pinned` on the same bytes for full validation. Each approval remembers one public request, its admitted plan and the matrix digest together. Only an identical request and digest reuse that plan. Otherwise the holder admits the incoming request and uses its own plan.
Matching the last query text, result limit, full template inputs and digest reuses just the comparison, even for a fresh challenge on a query different from the artifact. On a miss the holder rehashes its approved matrices for identical synthesis inputs or synthesizes the incoming program afresh, then checks the digest before selection.
Direct `prove_many` calls can reveal cache timing. Use a `ReleaseSlot` for scheduled disclosure. Within one trust context [`ReleaseSlot::receive_with_cache`](../../skills/zk-answers/references/exact-prover.md#holder-memory) can reuse a local matrix across verifier pins after fetching the full artifact. A tight deadline can reveal prior use. Budget for cold validation and keep a separate cache per trust context. `receive` disables approval retention. Only the default shape uses the process-wide base matrix. Either path initializes it on first use.
The default cache retains at most eight artifacts and one GiB of tables with least recently used eviction. Use `HolderCache::with_limits(n, bytes)` for both bounds or `with_capacity(n)` for count only. Zero disables retention. `evict(pin)` removes all approvals under that pin and leaves existing clones live. Rotated keys with identical synthesis inputs, including query source and parameters, share a local matrix charged once per cache. Each new artifact still requires full key validation.

Setup decoding checks every point and compares the whole artifact. Registration and holder approval then validate it against local matrices. See [setup validation](../../skills/zk-answers/references/exact-prover.md#setup-validation). The extended setup and these checks require independent review.

The first public input binds the request digest, domain, challenge, window, entry, key digest, policy, bounds, query constants, canonical answer, decoded rows and compressed commitment. Every word that the circuit reads is also a public input of its own, in the order documented on `statement::Inputs`. The verifier computes the whole list and `VerifierKey` rejects any other length. The length depends only on the shape, and padding is zero. A very wide result keeps the first words as inputs of their own, up to the bound, and folds the rest into one last input.
Derive independent bases by SHA-256 of ASCII `sparq/exact-g16/commit/v1`, a byte index (blinder, high, low starting at zero) and big-endian u32 counter from zero. Accept canonical big-endian y, choose smaller x, clear the cofactor and require nonidentity prime subgroup membership. Blind two dataset hash limbs with a fresh uniform scalar. Encode little-endian y with high bit x > −x.
Inside the circuit, the dataset hash also tags the identity of every IRI and blank node that a signed table opens. In joins and groups no signed word can therefore equal an unbound cell, an unused row or a blank node of another credential. Over several credentials a join compares the identity, kind and value of a cell together, and the verifier checks all three against each term that is released as it was signed. The issuer still attests that they describe the same term, and that the text image, reference words and sort keys beside a row belong to it. With several credentials every order follows from the terms, not from signed sort keys, so the holder refuses to sort subjects longer than 30 bytes. The keys of quantities and subjects only break ties that the query leaves open, and those of quantities also choose between the decimal and the double form of a square. A computed term such as `STR(?n)` follows the value of its cell, while joins and `NOT EXISTS` go by the identity, so it relies on the issuer signing both for one term.
BN254's classical strength limits active soundness. The passive hiding target for honest proof bytes relies on fresh randomness and correct implementation.

## Holder prover and timing

For Groth16 the default `fast-prover` feature selects portable Rust. Disable defaults on `sparq-zk-exact` or its [answers adapter](../../skills/zk-answers/references/exact-prover.md) for the stock arkworks prover. Cargo unifies features across dependencies. Check `sparq_zk_exact::PROVER` or the routing benchmark's `prover` field (`portable` or `arkworks`). Both use the same setup, proof encoding and arkworks verifier.

Both paths check every constraint before proving and self-verify before consent. Each Groth16 blinder draws fresh OS entropy, and a failed draw aborts proving. See [tables and proof randomness](../../skills/zk-answers/references/exact-prover.md#tables-and-proof-randomness).

**Both provers are variable-time.** Scalar classes, signed window digits, bucket accesses and exceptional point additions affect timing and memory access. A local observer may learn private information. The portable prover chooses window widths from public bases, batches doublings, skips zeros and groups signed units. It never hashes private scalars for lookup. Isolate the holder and disable core dumps. Clearing owned buffers cannot erase every temporary copy. With `panic = "abort"` a panic skips drop-based clearing.

## 📚 Exchange and disclosures

**Joint answers of several holders.** Two to four credentials of different holders can fill the slots of one request. From `Approved::joint` on, three computing parties derive the shared witness, open the answer once every constraint without it holds, check the rest and make one ordinary presentation for the unchanged verifier. Soundness is that of one holder's answer, even if all parties collude. Privacy assumes separate parties of which at most one is corrupt and follows the protocol. Two together can read every contribution. The parties learn the credential digests, which link joint answers over one credential, the answer, the commitment's blinder and whether the checks hold. The caller supplies confidential authenticated channels and decides on the release. This covers the hidden Groth16 method only. Read the [guide](../../skills/zk-answers/references/exact-joint.md) for the supported queries and the [design record](../../research/zk-joint-answers.md), or run the `joint` example.

Keep the original `StoredRequest::create(template, &owner, session)?`. Read via `StoredRequest::read(bytes, issuers, &approved)?` or `StoredRequest::read_pinned(bytes, list_bytes, &approved)?`, then `present_many(&approved, origin, &wallet, &inputs, slot, select)`. Authenticate the origin independently. Selection authorizes local processing.
Use `service::ReleaseSlot { at, clock: &service::UtcClock, consent: &confirm }` with an absolute Unix second. Only a complete, self-verified candidate reaches `confirm(request, evidence)`. Return true to allow disclosure. Decline with `None` before wallet lookup.
Call `verify` on the original with the owner key, domain and durable shared `AcceptOnce` store. Credit only `Acceptance::session`. The Unix store requires private storage, flock, directory sync and an authoritative monotone clock. Preserve hard links for pseudonym pairs. Draft UTC seconds are inclusive.
The comparison adapter uses one bearer and half-open windows. Companion registration under VCQ-AUT-1 remains open.

The hidden method’s default disclosure target is request, answer, result kind and fact of presentation. Opting into pseudonyms adds the scoped value. The presentation carries the full pinned list. Agreed commitments link exchanges. Silence or diagnostics may disclose unsupported query, checks, suite or plan, bad encoding, request, key or policy, unavailable or invalid credentials, capacity, commitment or proof failure, withheld consent, time window or deadline, origin mismatch, replay or store failure. A list mismatch gives `Error::NeededConditions`. Holder read, presentation and proving return only `Error::Refused`, except that direct proving also returns `Error::TooManyRows` and `Error::OutsideConditions(condition)`. Keep both local. They precede consent. Schedule release at a fixed public slot allowing for cold validation. Refuse missed deadlines. Use local proving and unlinkable transport. The service gates release on its trusted clock. It cannot hide missed slots, external transport timing, network identity, wallet search, silence or cross-query inference.

## License

MIT

## Signed query coverage

Experimental and externally unaudited. Use `coverage::PolicyV1` when a
COUNT or NOT EXISTS answer needs an issuer's assurance that the agreed
collection covers the question. Ordinary exact verification establishes
the answer over selected inputs only.

1. Agree on a `ScopeV1` with the authority. Pin its Ed25519 verification
   key and scope independently of the presenter. Each opaque 32-byte ID
   must identify one agreed registry, subject, claim set or collection
   procedure. Define their meaning and historical interval out of band.
2. Put the agreement commitment in the template before creating the
   `service::StoredRequest`. Keep the opening with the holder. The authority
   must check that this commitment represents the complete collection
   needed for the entire query in scope, including exclusions and duplicates.
   A commitment alone gives the authority no evidence of that fact.
3. Have that authority sign `policy.signing_bytes(&stored, from, until)?`
   with Ed25519. Send the signature and its validity interval separately as
   `AssertionV1`. Both intervals use Unix seconds with exclusive ends. The
   validity interval must cover the whole request window.
4. Present normally with `Inputs::agreement`. Call
   `policy.verify(&stored, &assertion, &verifier, &presentation, domain, &store)?`
   with the same durable acceptance store as ordinary requests. Retain the
   returned scope and issuer with the answer. Never fall back to ordinary
   verification when coverage is required.

V1 signs the existing canonical request digest and commitment. A new
challenge or changed query requires fresh issuance. This costs an online
issuer interaction and may reveal the query and commitment to that issuer.
It avoids inferring that a signature for one filter covers a different
filter or a nested pattern. No proof, key or service encoding changes.
The assertion conveys the issuer's statement within scope. It cannot
establish real-world completeness or cover an unrelated dataset.
