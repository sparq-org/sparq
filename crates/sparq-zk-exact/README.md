# sparq-zk-exact

Experimental, externally unaudited, unpublished and opt-in. The engine stays independent.

## 🚀 Quickstart

Use `urn:sparq:vcq:method:exact-g16:v2` with `Request::allowed_types` set to `vec![columns::LICENCE.into()]` and one to sixteen issuers sharing one signed schema. Use `IssuerKey::Hidden(public_key)` for the default hidden method.
Choose a maximum of one to four credentials and a minimum up to that maximum. For bearer use set `Checks::default()`, `trust_list: None` and `input_commitment: None`.

**Exact answers cover only the credentials the holder presents.** Omitted eligible credentials can change absence, counts and rankings. Require `min_credentials >= 1` for negation, OPTIONAL, MINUS, groups, aggregates, slices including ORDER BY with LIMIT, and conditional or existence-valued expressions. A positive minimum still permits selection. For completeness, require an issuer-certified collection or an agreed dataset. Use a query-visible credential count when the number matters.

```sparql
PREFIX schema: <https://schema.org/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ASK { ?driver schema:birthDate ?dob . FILTER(?dob <= "2009-05-23"^^xsd:date) }
```

Use timezone-free, positive four-digit years. Missing dates give false. For every form and schema, omit VERSION or use `VERSION '1.2'`. The method evaluates every query under SPARQL 1.2, where a language-tagged string has no Boolean value. The production parser receives the original bytes. The parser rejects Unicode codepoint escapes outside strings and IRI references, even in comments. Both delimiter nesting and algebra depth are limited to 96. ADJUST is unsupported.

Set `max_results` before setup. The shape reserves `min(live_bound, max_results)` rows, at most 256. Every live occurrence counts and must appear exactly once. Excess rows give the holder `Error::TooManyRows` before consent. Keep this local. The scheduled service reveals only a decline.

`Plan::explain(query, slots, max_results, schema)` reports operator bounds. Release work charges switches times words moved plus public cells. Key bits, repeated comparisons and the 128 MiB serialized setup cap still apply. `Request::explain()` adds carrier bytes and setup sizing. Zero `setup_bytes` means unmeasured. Temporary memory can exceed this cap. A registered key supplies the fixed size plus the query source length. Use `Plan::bounded(query, slots, max_results)` for a compact preview. Production synthesis rejects instance outlining. Key generation checks finalized dimensions.

When `public_tail` is set, both endpoints derive the split from the query. The circuit proves the projected core bag. The verifier recovers it from the answer, evaluates final expressions and unsliced ORDER BY with `sparq_engine`, and checks the entire result. Only deterministic row expressions reading projected, blank-free columns qualify. Equal keys must imply equal rows. DISTINCT, grouping, HAVING and cuts stay in the circuit. For example, `SELECT ?v (UCASE(?v) AS ?out) { ?s <https://schema.org/name> ?v }` releases its input. Omitting `?v` prevents this split. Native work shares the admission budget. Use plain variable keys covering all bound core columns for public ordering, including long IRIs. A public sort cannot replace a private cut or settle ambiguous numeric spellings.

[`ClosedSelectPreview::classify`](../../skills/zk-answers/references/exact-order.md#closed-select-preview) checks credential independence structurally. Closed answers say nothing about credentials. For [closed SELECT folding](../../skills/zk-answers/references/exact-order.md#closed-public-patterns), inspect `public_projection`, `ordinary_failure` and `work`.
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

- Private ORDER BY routes ranks with rows. Adjacent live ranks must increase by at least zero for step 1 and one for step 2, with a 14-bit remainder. VALUES preserves encounter order within ties. DISTINCT keeps the first complete rank, including hidden keys.
- On a complete release the verifier can sort visible quantities within a fixed subject rank. A truncating page uses signed object order in the circuit, then subject when needed. With one credential, a direct subject order uses the issuer's full IRI key. The planner rejects potentially distinguishing private blank keys before wallet access.
- An observable private LIMIT or OFFSET needs an ORDER BY key that depends on a value the query leaves free. The planner follows live operands through BIND, aliases and projections to any operator that binds them. Constants, a VALUES column with one value and variables pinned by a FILTER supply nothing. See the [scope and filter examples](../../skills/zk-answers/references/exact-order.md#ordering-and-aggregates).
- This check reads the query and the schema, never the wallet or the request policy. After checking complete tie order, `Request::explain()` distinguishes fixed keys from a missing order. Request admission and `Setup::generate_for` both require issuer IRIs to fit the signed table’s 256-byte limit.
- A guaranteed first variable in COALESCE can supply a full public sort of a single released column or pass a global count through aliases. Discarded branches still undergo validation. Empty `COALESCE()` gives an error if evaluated. DISTINCT retains membership checks.
- SAMPLE and GROUP_CONCAT preserve eligible VALUES order. An independent SELECT inside EXISTS starts a fresh scope and may sample the first public VALUES member unless a private condition can distinguish rows. Private SAMPLE requires a single possible member or a fixed identity. Use fresh GROUP BY aliases and omit repeated alias keys.
- For MIN and MAX use a grouping key, a bound canonical integer or publicly eligible boolean VALUES column, or a direct `NUMERIC4` quantity. For equal quantities MIN keeps the first object and MAX the last. The planner rejects masked boolean extrema before wallet access. An unrelated read cannot resolve a tie.

`request.subject_age(cutoff, validity_ms, accepted_snapshot_digests)?` requires one licence, one subject, one date on that subject, validity, status and holder binding. The general age ASK considers every date. The circuit checks every selected credential, the minimum count and every live pair by issuer IRI and canonical graph SHA-256, including credentials contributing no match.

- `TrustList::pin(url, &issuers)` encodes a compact JSON array of arrays containing suite, issuer, method and canonical Multikey strings. Preload the exact bytes (up to 64 KiB). Check SHA-256 before decoding.
- `validity_time` and `earliest_created` take signed Unix milliseconds. Start at validFrom or proof creation, include validUntil and exclude proof expiry. Freshness requires creation at or after the threshold.
- `StatusPolicy` accepts one to sixteen snapshot digests. Validate the list, minimum length and recency before pinning. `Snapshot::new` binds URL, purposes, uncompressed bytes and bit length up to `Snapshot::MAX_BITS`. Up to four root entries each require an in-range zero bit from the left. Only `allow_missing` permits no entries.
- `holder_binding: Some(vec![])` covers all issuers. A nonempty list narrows scope by issuer IRI. Every entry must name an issuer in the request, or the request is refused. Require one subject and one Multikey confidence method. Use the dedicated holder signature domains once per distinct in-scope key. Regenerate holder-binding setup artifacts. Signing can be delegated.
- `Agreement::create(&[&first, &second])` fixes ordered signed messages. Put its commitment in the request. Keep its opening private. Selection never establishes wallet coverage.

## Opt-in linkable method

`urn:sparq:vcq:method:exact-g16-linkable:compact:v3` adds the salted digest and native issuer signature per credential to the hidden method's disclosure target. **Every presentation of that credential is linkable by any verifier, observer or the issuer.** The pair is stable and transferable. Keep the salt private. ML-DSA-44 makes only the issuer signature post-quantum. Groth16 soundness remains classical, as do the commitment and holder binding assumptions.

Use [native issuance](../../skills/merkle-credentials/SKILL.md#revealed-column-signatures) with Ed25519 or ML-DSA-44. Pin one issuer and method with `IssuerKey::Linkable(key)`, no trust list and equal positive minimum and maximum.
The draft request explicitly carries the method, scheme and revealed mode. Generate a separate setup per linkable shape. Both native schemes use that same circuit.
Use `Imported::import_linkable` and opt in with `Inputs { allow_linkable: true, ..Default::default() }` for `present_many`. Default inputs refuse. Neither method falls back to the other.

The proof value appends each big-endian field digest and fixed-width signature in increasing digest order. Agreements use the same order. The verifier checks each signature and binds the exact pairs to the request.
The circuit compares the recomputed digests with one public input per slot and retains the fresh dataset commitment, all requested checks and the same holder setup validation.

## Setup and trust model

Upgrade both endpoints to `algebra-bn254-v14`. Regenerate setup, pins and stored requests for every shape. Method IDs, signed columns and issuer signatures are unchanged. The statement binds the profile, query, request bounds and full answer. Local validation checks the actual matrices.

Run `Request::explain()` for each schema. Pin the compiler revision, artifact and verifier key in trusted configuration. Check the revision before `ReleaseSlot::receive` because setup omits it. This call rejects earlier profiles before download and validates the artifact. `Incoming` takes only the verifier key pin. Compare the artifact SHA-256 with its trusted digest inside `fetch` before returning bytes.
Use `Setup::generate_for(&request)` per shape and retain `setup.verifier()?`. The artifact contains the public template query. Vary constants only within the same access plan. Publish only `setup.encode()`.
For `VerifierKey::register_own`, keep a separate SHA-256 pin of the entire artifact. Only use your own setup or an exclusively trusted registry. Never reuse another verifier's key.
Fixed-base setup uses variable-time table lookups indexed by secret scalars. Isolate setup and destroy secrets including temporary copies and crash dumps. Field and polynomial helpers can leave temporary values in allocator memory. Soundness assumes honest generation and destruction. The generator could simulate proofs, limiting third-party evidence to parties trusting that generator.

For incoming artifacts use [ReleaseSlot::receive](../../skills/zk-answers/SKILL.md#exact-bounded-answers). It checks public eligibility before fetching and validating inside the agreed interval. Budget for cold validation.
For local reuse `HolderCache::prefetch(vk_digest, &bytes)` looks up the digest of the entire setup. On a miss it checks the supplied verifier pin against the compressed verifier key after parsing the setup header and before decoding points. A mismatch returns `Error::Key`. A match still requires full decoding, a pin check on the decoded key and local validation. If you have request bytes, call `StoredRequest::check_profile(bytes)?` before retrieval or prefetch. It checks the size limit, exact compact JSON round trip, `QueryRequest` type and a single exact proof method with the current profile. Duplicate members fail this check. Use compact JSON with object keys recursively sorted as in RFC 8785 (by UTF-16 code units), including inside arrays. Keep array order and duplicates in result rows. This rule also covers RDF JSON parameters, SELECT statement inputs and presentations, even with `serde_json/preserve_order`. Recreate any insertion-ordered requests with `StoredRequest::create` and produce fresh presentations. Reordering an old request by hand can leave a stale digest. After approval, always use `StoredRequest::read` or `read_pinned` on the same bytes for full validation. Each approval remembers one public request, its admitted plan and the matrix digest together. Only an identical request and digest reuse that plan. Otherwise the holder admits the incoming request and uses its own plan.
Matching the last query text, result limit, full template inputs and digest reuses just the comparison, even for a fresh challenge on a query different from the artifact. On a miss the holder rehashes its approved matrices for identical synthesis inputs or synthesizes the incoming program afresh, then checks the digest before selection.
Direct `prove_many` calls can reveal cache timing. Use a `ReleaseSlot` for scheduled disclosure. Within one trust context [`ReleaseSlot::receive_with_cache`](../../skills/zk-answers/references/exact-prover.md#holder-memory) can reuse a local matrix across verifier pins after fetching the full artifact. A tight deadline can reveal prior use. Budget for cold validation and keep a separate cache per trust context. `receive` disables approval retention. Only the default shape uses the process-wide base matrix. Either path initializes it on first use.
The default cache retains at most eight artifacts and one GiB of tables with least recently used eviction. Use `HolderCache::with_limits(n, bytes)` for both bounds or `with_capacity(n)` for count only. Zero disables retention. `evict(pin)` removes all approvals under that pin and leaves existing clones live. Rotated keys with identical synthesis inputs, including query source and parameters, share a local matrix charged once per cache. Each new artifact still requires full key validation.

Setup decoding recovers public query coordinates with BN254 field arithmetic and checks the curve equation, sign and subgroup membership of every point. For the G2 query, points share field inversions but each must pass its own subgroup test. The decoder compares the full artifact body with arkworks reserialization as it is written. Each chunk must match and the input must be exhausted.
Approval and registration return `Error::Key` for inconsistent vector lengths and `Error::Plan` for a mismatch with the local template. The A query length must equal the variable count and the H query length plus one must equal the evaluation domain size. For a fresh dynamic template, budget for full symbolic synthesis under the plan limits even for a small key. Both paths check dimensions before expanding rows. Instance outlining is test-only. The fixed age matrix is built once per process on first use, before this check. Matching dimensions still require full validation against local matrices. Setup and validation expand only the symbolic expressions needed by local rows. Intermediate storage is reused after the last reference. Raw rows are tested against arkworks before ordering the factors.
With or without `fast-prover`, holder cache misses and verifier key registration use the same setup decoder and variable-time validation. The checks of powers, quotient relations and query vectors use a local Libsnark reduction and random batches. They read signed windows of the coefficients and their field transforms. Large validation sums batch affine additions within each window after individual point checks. The equations of one group share their random coefficients, which are drawn after decoding has fixed every point.
During presentation the holder checks the assignment against each row and self-verifies the three-point Groth16 proof. The extended setup and these checks require independent review.

The first public input binds the request digest, domain, challenge, window, entry, key digest, policy, bounds, query constants, canonical answer, decoded rows and compressed commitment. Every word that the circuit reads is also a public input of its own, in the order documented on `statement::Inputs`. The verifier computes the whole list and `VerifierKey` rejects any other length. The length depends only on the shape, and padding is zero. A very wide result keeps the first words as inputs of their own, up to the bound, and folds the rest into one last input.
Derive independent bases by SHA-256 of ASCII `sparq/exact-g16/commit/v1`, a byte index (blinder, high, low starting at zero) and big-endian u32 counter from zero.
Accept canonical big-endian y, choose smaller x, clear the cofactor and require nonidentity prime subgroup membership. Blind two dataset hash limbs with a fresh uniform scalar. Encode little-endian y with high bit x > −x.
Inside the circuit, the dataset hash also tags the identity of every IRI and blank node that a signed table opens. In joins and groups no signed word can therefore equal an unbound cell, an unused row or a blank node of another credential. Over several credentials a join compares the identity, kind and value of a cell together, and the verifier checks all three against each term that is released as it was signed. The issuer still attests that they describe the same term, and that the text image, reference words and sort keys beside a row belong to it.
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

**Joint answers of several holders.** Two to four credentials of different holders can fill the slots of one request. From `Approved::joint` on, three computing parties derive the shared witness, open the answer once every constraint without it holds, check the rest and make one ordinary presentation for the unchanged verifier. Soundness is that of one holder's answer, even if all parties collude. Privacy assumes separate parties of which at most one is corrupt and follows the protocol. Two together can read every contribution. The parties learn the credential digests, which link joint answers over one credential, the answer, the commitment's blinder and whether the checks hold. The caller supplies confidential authenticated channels and decides on the release. Read the [guide](../../skills/zk-answers/references/exact-joint.md) for the supported queries and the [design record](../../research/zk-joint-answers.md), or run the `joint` example.

Keep the original `StoredRequest::create(template, &owner, session)?`. Read via `StoredRequest::read(bytes, issuers, &approved)?` or `StoredRequest::read_pinned(bytes, list_bytes, &approved)?`, then `present_many(&approved, origin, &wallet, &inputs, slot, select)`. Authenticate the origin independently. Selection authorizes local processing.
Use `service::ReleaseSlot { at, clock: &service::UtcClock, consent: &confirm }` with an absolute Unix second. Only a complete, self-verified candidate reaches `confirm(request, evidence)`. Return true to allow disclosure. Decline with `None` before wallet lookup.
Call `verify` on the original with the owner key, domain and durable shared `AcceptOnce` store. Credit only `Acceptance::session`. The Unix store requires private storage, flock, directory sync and an authoritative monotone clock. Draft UTC seconds are inclusive.
The comparison adapter uses one bearer and half-open windows. Companion registration under VCQ-AUT-1 remains open.

The hidden method’s target disclosure is request, answer, result kind and fact of presentation. The presentation carries the full pinned list. Agreed commitments link exchanges.
Silence or diagnostics may disclose unsupported query, checks, suite or plan, bad encoding, request, key or policy, unavailable or invalid credentials, capacity, commitment or proof failure, withheld consent, time window or deadline, origin mismatch, replay or store failure.
Holder read, presentation and proving return only `Error::Refused`. Keep local diagnostics private.
Schedule release at a fixed public slot allowing for cold validation. Refuse missed deadlines. Use local proving and unlinkable transport. The service gates release on its trusted clock.
It cannot hide missed slots, external transport timing, network identity, wallet search, silence or cross-query inference.

## License

MIT
