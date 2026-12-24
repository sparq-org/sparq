# sparq-zk-exact

Experimental, externally unaudited, unpublished and opt-in. The engine stays independent.

## 🚀 Quickstart

Use `urn:sparq:vcq:method:exact-g16:v1` with `Request::allowed_types` set to `vec![columns::LICENCE.into()]` and one to sixteen issuers sharing one signed schema. Use `IssuerKey::Hidden(public_key)` for the default hidden method.
Choose a maximum of one to four credentials and a minimum up to that maximum. For bearer use set `Checks::default()`, `trust_list: None` and `input_commitment: None`.

**Exact answers cover only the credentials the holder presents.** Omitted eligible credentials can change absence, counts and rankings. Require `min_credentials >= 1` for negation, OPTIONAL, MINUS, groups, aggregates, slices including ORDER BY with LIMIT, and conditional or existence-valued expressions. A positive minimum still permits selection. For completeness, require an issuer-certified collection or an agreed dataset. Use a query-visible credential count when the number matters.

```sparql
PREFIX schema: <https://schema.org/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ASK { ?driver schema:birthDate ?dob . FILTER(?dob <= "2009-05-23"^^xsd:date) }
```

Use timezone-free, positive four-digit years. Missing dates give false. For every form and schema, omit VERSION or use `VERSION '1.1'`. The production parser receives the original bytes. The parser rejects Unicode codepoint escapes outside strings and IRI references, even in comments. Both delimiter nesting and algebra depth are limited to 96. ADJUST is unsupported.

Preview the compact shape with `Plan::bounded(query, slots, max_results)`. `Plan::explain(query, slots, max_results, schema)` reports operator bounds. Admission charges for key bits and field equalities, including repeated groups and DISTINCT width. `Request::explain()` includes carrier bytes, a separate 128 MiB serialized setup cap and the first failure. A zero `setup_bytes` means sizing has not run. A registered key provides the fixed size plus the request's source length.
The cap applies to serialized bytes. Temporary memory can exceed it. A fresh preview counts rows and witnesses before expanding symbolic expressions. Only synthetic tests enable instance outlining. Production synthesis rejects it with `Error::Plan`. Key generation always checks the finalized dimensions before creating a key.

Use [`ClosedSelectPreview::classify`](../../skills/zk-answers/references/exact-order.md#closed-select-preview) to inspect a query for credential independence without evaluating it. This structural preview does not enable a proof method. A closed result says nothing about a credential. For [closed SELECT folding](../../skills/zk-answers/references/exact-order.md#closed-public-patterns) on wide schemas, inspect `public_projection`, `ordinary_failure` and `work` separately. Both endpoints can compute closed public SELECTs with `sparq_engine`.
Bounded integer overflow in addition, subtraction, multiplication, negation and ABS can produce integral doubles. Admission checks magnitude, precision and subsequent operations. Out-of-range integer casts are errors.
Wide final [string projections](../../skills/zk-answers/references/exact-order.md#final-projections) take one bound name up to 128 UTF-8 bytes or STR on a guaranteed IRI up to 256 bytes. Reversible functions reconstruct and check source identity from the released term.
AVG returns integer zero at count zero. Exhausted COALESCE is an error. `COUNT(DISTINCT *)` compares visible bindings. The default graph merges scoped triples. See [query limits and tie rules](../../skills/zk-answers/SKILL.md#exact-bounded-answers).
Read `Acceptance::select` for rows or `Acceptance::graph` and `Construct::nquads()` for graphs. An empty `@graph` array extends the presentation draft. The Boolean `answer` reports nonemptiness.

## ✨ Issuance and checks

Reissue compact `LICENCE3` credentials with `columns::issue_with_times`, a dedicated Baby Jubjub key and fresh salt. For `LICWIDE3` use `columns::issue_for(columns::WIDE_SCHEMA, input, method, &key, salt, times)`. Call `Imported::import` once.
For [IRI resolution with a public BASE](../../skills/zk-answers/references/exact-order.md#relative-iris), including paths with their own authority, use `columns::REFERENCE_SCHEMA` (`IRIPATH2`). Reissue provisional `IRIPATH1` credentials and regenerate setup and verifier pins.
Use `columns::TEXT_SCHEMA` for [signed name views](../../skills/zk-answers/references/exact-order.md#signed-name-views), including Unicode case conversion and casts. Reissue to add these private views. The issuer asserts [complete projections](../../skills/merkle-credentials/SKILL.md#signed-tables). `Table::roots_only()` retains every root for ASK shortcuts.
`Width::encoding` identifies fixed-point terms, signed identities or final products. See [expression widths and product limits](../../skills/zk-answers/references/exact-order.md#terminal-products).

Use `NUMERIC_SCHEMA` for bounded payment joins and `INDEXED_SCHEMA` for fixed subject and predicate lookup. For windows projecting one scanned quantity, `NUMERIC4` authenticates the literal’s [compact index order](../../skills/zk-answers/SKILL.md#query-profile).
The [canonical compact build](../../skills/zk-answers/references/exact-order.md#ordering-and-aggregates) defines the reference scan order. Other index sets can visit tied terms in a different order. Use unique ORDER BY keys for portability. Set `SPARQ_EXPECT_COMPACT=1` in the compact CI test to require SPO, POS and OSP. Leave it unset for ordinary index tests.

- ORDER BY sets primary ranks. VALUES preserves input order within a rank. Direct copies retain scan order through transparent projections. DISTINCT keeps the first complete rank, including hidden keys. The planner rejects incomplete ranks before setup if tied rows could change the answer. A permanently unbound column cannot distinguish ties.
- On a complete release the verifier can sort visible quantities within a fixed subject rank. A truncating page uses signed object order in the circuit, then subject when needed. A direct subject order uses the issuer's full IRI key. The planner rejects potentially distinguishing private blank keys before wallet access.
- An observable private LIMIT or OFFSET needs an ORDER BY key that can vary on VALUES or a signed predicate page. See the [scope and filter examples](../../skills/zk-answers/references/exact-order.md#ordering-and-aggregates). Both example rows must pass the original filters and computed bindings on the same pages. A filter lookup can affect eligibility but cannot supply a key outside the source page. The examples support a fixed-predicate default graph triple, optionally guarded by BOUND. Use `Request::explain()` to check a cut under the actual time, status and holder policies. Request admission and `Setup::generate_for` both require issuer IRIs to fit the signed table’s 256-byte limit. A minimum creation time later than the validity instant requires an explicit `vc:validFrom`. `Plan::explain()` sees only the schema and public bounds. The planner reserves required facts in each credential and applies document, predicate and indexed subject limits separately before merging the default graph. The planner follows required Boolean filter results through BIND. The planner tries required ground triples together and checks live scan pairs before fallback rows. Live quantities, skipped IF arms and excluded lookup endpoints each have four places including numeric neighbors. The scan keeps at most two earlier rows to compare with the next candidate. Pin the compiler revision because setup loading repeats the bounded search. An optional unlisted predicate may be absent. A lookup that needs an unknown credential identity or an unsupported pattern can prevent admission.
- Admission counts repeated expressions once, comparing constants by RDF identity. Constant bindings, equivalent IN entries and matching inclusive bounds can fix an operand across copies. The planner checks numeric spellings against issuer limits and handles allowed and excluded `sameTerm` spellings separately from value equality and bounds. Bounded search can miss legal pairs. After checking complete tie order, `Request::explain()` distinguishes inconclusive variation from a missing order.
- A guaranteed first variable in COALESCE can supply a full public sort of a single released column or pass a global count through aliases. Discarded branches still undergo validation. Empty `COALESCE()` gives an error if evaluated. DISTINCT retains membership checks.
- SAMPLE and GROUP_CONCAT preserve eligible VALUES order. An independent SELECT inside EXISTS starts a fresh scope and may sample the first public VALUES member unless a private condition can distinguish rows. Private SAMPLE requires a single possible member or a fixed identity. Use fresh GROUP BY aliases and omit repeated alias keys.
- For MIN and MAX use a grouping key, a bound canonical integer or publicly eligible boolean VALUES column, or a direct `NUMERIC4` quantity. For equal quantities MIN keeps the first object and MAX the last. The planner rejects masked boolean extrema before wallet access. An unrelated read cannot resolve a tie.

`request.subject_age(cutoff, validity_ms, accepted_snapshot_digests)?` requires one licence, one subject, one date on that subject, validity, status and holder binding. The general age ASK considers every date. The circuit checks every selected credential, the minimum count and every live pair by issuer IRI and canonical graph SHA-256, including credentials contributing no match.

- `TrustList::pin(url, &issuers)` encodes a compact JSON array of arrays containing suite, issuer, method and canonical Multikey strings. Preload the exact bytes (up to 64 KiB). Check SHA-256 before decoding.
- `validity_time` and `earliest_created` take signed Unix milliseconds. Start at validFrom or proof creation, include validUntil and exclude proof expiry. Freshness requires creation at or after the threshold.
- `StatusPolicy` accepts one to sixteen snapshot digests. Validate the list, minimum length and recency before pinning. `Snapshot::new` binds URL, purposes, uncompressed bytes and bit length up to `Snapshot::MAX_BITS`. Up to four root entries each require an in-range zero bit from the left. Only `allow_missing` permits no entries.
- `holder_binding: Some(vec![])` covers all issuers. A nonempty list narrows scope by issuer IRI. Require one subject and one Multikey confidence method. Use the dedicated holder signature domains once per distinct in-scope key. Regenerate holder-binding setup artifacts. Signing can be delegated.
- `Agreement::create(&[&first, &second])` fixes ordered signed messages. Put its commitment in the request. Keep its opening private. Selection never establishes wallet coverage.

## Opt-in linkable method

`urn:sparq:vcq:method:exact-g16-linkable:compact:v2` adds the salted digest and native issuer signature per credential to the hidden method's disclosure target. **Every presentation of that credential is linkable by any verifier, observer or the issuer.** The pair is stable and transferable. Keep the salt private. ML-DSA-44 makes only the issuer signature post-quantum. Groth16 soundness remains classical, as do the commitment and holder binding assumptions.

Use [native issuance](../../skills/merkle-credentials/SKILL.md#revealed-column-signatures) with Ed25519 or ML-DSA-44. Pin one issuer and method with `IssuerKey::Linkable(key)`, no trust list and equal positive minimum and maximum.
The draft request explicitly carries the method, scheme and revealed mode. Generate a separate setup per linkable shape. Both native schemes use that same circuit.
Use `Imported::import_linkable` and opt in with `Inputs { allow_linkable: true, ..Default::default() }` for `present_many`. Default inputs refuse. Neither method falls back to the other.

The proof value appends each big-endian field digest and fixed-width signature in increasing digest order. Agreements use the same order. The verifier checks each signature and binds the exact pairs to the request.
The circuit folds the recomputed digests into the public input and retains the fresh dataset commitment, all requested checks and the same holder setup validation.

## Post-quantum method

`urn:sparq:vcq:method:exact-whir:v1` proves the same exact relation without Groth16 and without Baby Jubjub issuer signatures. Soundness and zero knowledge rest on hash functions only: a blinded Spartan sumcheck and a hiding WHIR commitment ([`sparq-whir`](../sparq-whir/README.md)) in the Johnson-bound regime. There is no setup: holder and verifier each compile the request shape, and the verification key is a digest of those matrices and the proof parameters.

Each issuer is an ML-DSA-44 key with a signed Poseidon2 registry root (`IssuerKey::Registry { key, root }`). The verifier checks the root signature natively. Each live slot proves membership of its private credential message under one listed root, so no signature is revealed and presentations stay unlinkable. The dataset commitment is a Poseidon2 hash with a uniform field blinder. Holder binding uses a hash holder key (`registry::holder_multikey`); the proof shows knowledge of its preimage. Reusable agreements (`input_commitment`) and linkable suites are refused.

Issue with `columns::registry::issue`, build a `Registry`, sign its root and hand the holder a `Membership`. The holder calls `Imported::import_registry`. Use `StoredRequest::create_pq`, `read_pq`, `present_pq` and `verify_pq`, or `pq::prove` and `pq::verify` directly. Proofs have one fixed length per shape. They are much larger than Groth16 proofs; set `max_bytes` from `pq::PROOF_BOUND`.

## Setup and trust model

The `algebra-bn254-v12` profile labels the ordered constraint convention in requests and proof statements. Local matrix validation checks the actual order for every setup. Upgrade both endpoints together. The profile change alone preserves existing credential encodings. Regenerate setup, record the compiler revision alongside the artifact and verifier key pins in trusted configuration and recreate outstanding requests. The setup header carries no compiler revision. Your application must check trusted revision metadata before calling `ReleaseSlot::receive`. It rejects earlier profiles before download and validates the artifact, but `Incoming` takes only the verifier key pin. When pinning the full artifact, compare its SHA-256 with the trusted digest inside `fetch` before returning the bytes.
Run `Request::explain()` again for every schema, including closed IRI projections. Retire templates that allowed holder-selected SAMPLE or used identity order for VALUES. Rebuild affected aggregate, GROUP BY alias, ordered release, DISTINCT, page count and window templates, including development versions that moved unbound cells in a folded final order. The planner rejects conflicting short-circuit layouts.
Use `Setup::generate_for(&request)` per shape and retain `setup.verifier()?`. The artifact contains the public template query. Vary constants only within the same access plan. Publish only `setup.encode()`.
For `VerifierKey::register_own`, keep a separate SHA-256 pin of the entire artifact. Only use your own setup or an exclusively trusted registry. Never reuse another verifier's key.
Fixed-base setup uses variable-time table lookups indexed by secret scalars. Isolate setup and destroy secrets including temporary copies and crash dumps. Field and polynomial helpers can leave temporary values in allocator memory. Soundness assumes honest generation and destruction. The generator could simulate proofs, limiting third-party evidence to parties trusting that generator.

For incoming artifacts use [ReleaseSlot::receive](../../skills/zk-answers/SKILL.md#exact-bounded-answers). It checks public eligibility before fetching and validating inside the agreed interval. Budget for cold validation.
For local reuse `HolderCache::prefetch(vk_digest, &bytes)` looks up the digest of the entire setup. On a miss it checks the supplied verifier pin against the compressed verifier key after parsing the setup header and before decoding points. A mismatch returns `Error::Key`. A match still requires full decoding, a pin check on the decoded key and local validation. If you have request bytes, call `StoredRequest::check_profile(bytes)?` before retrieval or prefetch. It checks the size limit, exact compact JSON round trip, `QueryRequest` type and a single exact proof method with the current profile. Duplicate members fail this check. Use compact JSON with object keys recursively sorted in Rust string order, including inside arrays. Keep array order and duplicates in result rows. This rule also covers RDF JSON parameters, SELECT statement inputs and presentations, even with `serde_json/preserve_order`. Recreate any insertion-ordered requests with `StoredRequest::create` and produce fresh presentations. Reordering an old request by hand can leave a stale digest. After approval, always use `StoredRequest::read` or `read_pinned` on the same bytes for full validation. Each approval remembers one public request, its admitted plan and the matrix digest together. Only an identical request and digest reuse that plan. Otherwise the holder admits the incoming request and uses its own plan.
Matching the last query text, result limit, full template inputs and digest reuses just the comparison, even for a fresh challenge on a query different from the artifact. On a miss the holder rehashes its approved matrices for identical synthesis inputs or synthesizes the incoming program afresh, then checks the digest before selection.
Direct `prove_many` calls can reveal cache timing. Use a `ReleaseSlot` for scheduled disclosure. Within one trust context [`ReleaseSlot::receive_with_cache`](../../skills/zk-answers/references/exact-prover.md#holder-memory) can reuse a local matrix across verifier pins after fetching the full artifact. A tight deadline can reveal prior use. Budget for cold validation and keep a separate cache per trust context. `receive` disables approval retention. Only the default shape uses the process-wide base matrix. Either path initializes it on first use.
The default cache retains at most eight artifacts and one GiB of tables with least recently used eviction. Use `HolderCache::with_limits(n, bytes)` for both bounds or `with_capacity(n)` for count only. Zero disables retention. `evict(pin)` removes all approvals under that pin and leaves existing clones live. Rotated keys with identical synthesis inputs, including query source and parameters, share a local matrix charged once per cache. Each new artifact still requires full key validation.

Setup decoding recovers public query coordinates with BN254 field arithmetic and checks the curve equation, sign and subgroup membership of every point. For the G2 query, points share field inversions but each must pass its own subgroup test. The decoder compares the full artifact body with arkworks reserialization as it is written. Each chunk must match and the input must be exhausted.
Approval and registration return `Error::Key` for inconsistent vector lengths and `Error::Plan` for a mismatch with the local template. The A query length must equal the variable count and the H query length plus one must equal the evaluation domain size. For a fresh dynamic template, budget for full symbolic synthesis under the plan limits even for a small key. Both paths check dimensions before expanding rows. Instance outlining is test-only. The fixed age matrix is built once per process on first use, before this check. Matching dimensions still require full validation against local matrices. Setup and validation expand only the symbolic expressions needed by local rows. Intermediate storage is reused after the last reference. Raw rows are tested against arkworks before ordering the factors.
With or without `fast-prover`, holder cache misses and verifier key registration use the same setup decoder and variable-time validation. The checks of powers, quotient relations and query vectors use a local Libsnark reduction and independent random batches. They read signed windows of the coefficients and their field transforms. Large validation sums batch affine additions within each window after individual point checks. Each equation keeps its own original coefficients.
During presentation the holder checks the assignment against each row and self-verifies the three-point Groth16 proof. The extended setup and these checks require independent review.

The public input binds the request digest, domain, challenge, window, entry, key digest, policy, bounds, query constants, canonical answer, decoded rows and compressed commitment.
Derive independent bases by SHA-256 of ASCII `sparq/exact-g16/commit/v1`, a byte index (blinder, high, low starting at zero) and big-endian u32 counter from zero.
Accept canonical big-endian y, choose smaller x, clear the cofactor and require nonidentity prime subgroup membership. Blind two dataset hash limbs with a fresh uniform scalar. Encode little-endian y with high bit x > −x.
BN254's classical strength limits active soundness. The passive hiding target for honest proof bytes relies on fresh randomness and correct implementation.

## Holder prover and timing

The default `fast-prover` feature selects portable Rust. Disable defaults on `sparq-zk-exact` or its [answers adapter](../../skills/zk-answers/references/exact-prover.md) for the stock arkworks prover. Cargo unifies features across dependencies. Check `sparq_zk_exact::PROVER` or the routing benchmark's `prover` field (`portable` or `arkworks`). Both use the same setup, proof encoding and arkworks verifier.

Portable tables are bound to the validated key and matching local matrices. The portable prover shares transforms across keys only for identical public domains. MSMs reject length mismatches. Edwards hints check the key point. Setup uses the original gadgets.
Both paths check every constraint before proving and self-verify before consent. SHAKE256 binds fresh OS entropy to the private assignment hash, public input, verifier pin and complete artifact digest.
Each Groth16 blinder adds its own independent, rejection-sampled OS field mask to an offset reduced from 64 SHAKE256 bytes. Every hedge output is usable. With ideal OS draws the pair is exactly uniform even given the hedge.
OS failures and exhausted mask retries abort proving. The hedge alone offers only computational protection under entropy reuse. Restoring all inputs including the OS draws can repeat the blinders.

**Both provers are variable-time.** Scalar classes, signed window digits, bucket accesses and exceptional point additions affect timing and memory access. A local observer may learn private information.
The portable prover chooses window widths from public bases, batches doublings, skips zeros and groups signed units. It never hashes private scalars for lookup. Isolate the holder and disable core dumps. Clearing owned buffers cannot erase every temporary copy. With `panic = "abort"` a panic skips drop-based clearing.

## 📚 Exchange and disclosures

Keep the original `StoredRequest::create(template, &owner, session)?`. Read via `StoredRequest::read(bytes, issuers, &approved)?` or `StoredRequest::read_pinned(bytes, list_bytes, &approved)?`, then `present_many(&approved, origin, &wallet, &inputs, slot, select)`. Authenticate the origin independently. Selection authorizes local processing.
Use `service::ReleaseSlot { at, clock: &service::UtcClock, consent: &confirm }` with an absolute Unix second. Only a complete, self-verified candidate reaches `confirm(request, evidence)`. Return true to allow disclosure. Decline with `None` before wallet lookup.
Call `verify` on the original with the owner key, domain and durable shared `AcceptOnce` store. Credit only `Acceptance::session`.
The Unix store requires private storage, flock, directory sync and an authoritative monotone clock. Draft UTC seconds are inclusive.
The comparison adapter uses one bearer and half-open windows. Companion registration under VCQ-AUT-1 remains open.

The hidden method’s target disclosure is request, answer, result kind and fact of presentation. The presentation carries the full pinned list. Agreed commitments link exchanges.
Silence or diagnostics may disclose unsupported query, checks, suite or plan, bad encoding, request, key or policy, unavailable or invalid credentials, capacity, commitment or proof failure, withheld consent, time window or deadline, origin mismatch, replay or store failure.
Holder read, presentation and proving return only `Error::Refused`. Keep local diagnostics private.
Schedule release at a fixed public slot allowing for cold validation. Refuse missed deadlines. Use local proving and unlinkable transport. The service gates release on its trusted clock.
It cannot hide missed slots, external transport timing, network identity, wallet search, silence or cross-query inference.

## License

MIT
