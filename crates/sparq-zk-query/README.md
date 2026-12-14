# sparq-zk-query

Research grade, externally unaudited, unpublished and opt-in. The default compiler uses Noir. [Native ACIR](../sparq-zk-acir) uses `Compiler::native` with its own key cache.

## ✨ Compiler contracts

Public request bounds choose the smallest fitting credential, quad and table buckets.
The key reveals capacities and query structure. Private counts cannot select another bucket. An exceeded bound stops proof preparation.
Separate public quad limits choose the ordered credential-slot buckets. `OpeningProfile` selects compact
`Solid` bounds, `LongObjects` for holder Multikey lexicals, or `Extended` for larger resource identifiers.
The request stores selected opening bounds and optional envelope consumers. The plan hash commits both.

Constants are public parameters. The plan hash commits to wiring, schemas, row buckets,
bound-check selection, the generation mode and expression constant datatype classes.
Rows sort lexicographically by term encoding in schema order. Core SCAN uses private `target[D]` and
`source[R]` indices to check completeness, uniqueness and the first matching source payload.
Repeated variables match by RDF term identity and keep the first position's payload.
Default scans mask reserved issuer slots. Closed graph scans match graph terms. Subqueries keep the active graph and implement REDUCED as DISTINCT.
Joins consume one output occurrence per compatible pair. FILTER checks its complete stable subsequence by destination rank. Leading projections preserve row order.
`Answer::encode_for_plan` checks uniqueness, engine term order with canonical ties and computed columns.
Use `Trace::witness_result` for [proved columns](../../research/zk-minimal-disclosure.md) and `driver::release_vocabulary(&credentials, &result_terms)?` for `Answer::release`.

OPTIONAL supports boolean filters with EXISTS and NOT EXISTS. Each left occurrence
keeps all passing merges or falls back once. BIND preserves signed numeric terms and leaves errors unbound. Expressions distinguish values, SPARQL errors and capacity refusals.
Comparisons recompute keys from authenticated integer, decimal, date, dateTime, boolean and string lexicals. Identity uses RDF term encoding.
[Arithmetic filters](../../skills/zk-query-proofs/references/query-method-contracts.md#closed-graph-fixtures) accept exact XSD integer subtypes in public parameters. Private reads require a supported datatype and lexical length unless the entire cell matches a public parameter. Out-of-range values refuse.

The default graph contains only the merged credential claims. Each credential also gets a
request-scoped named graph. The reserved named graph
`<https://w3id.org/sparq/vcq#verifiedIssuers>` holds the method-derived `vcq:verifiedIssuer`
assertions. `GRAPH ?g` ranges over the credential graphs and the reserved graph.

Property paths use the active graph for every step and zero-length seed.
Sequences and alternatives preserve route multiplicity. Sequence midpoints are local to the join.
Nonempty negated property sets deduplicate endpoint pairs per direction and follow SCAN's payload rule. `+`, `*` and `?` return distinct pairs.
Zero-length matches use subjects and objects of the active graph or an explicit endpoint term.
The complete reachability table must fit even when the released answer is smaller.
See the [property path profile](../../skills/zk-query-proofs/references/query-method-contracts.md#property-paths) for capacity and composition limits.

Status paths carry actual bit-tree depth; active paths constrain unused siblings to zero. Admission checks
path length before bounded padding. The public accepted-snapshot set depth is separate.

## 🚀 Host contracts

Run `cargo test -p sparq-zk-query`. The default-off `ordered-json` feature selects
serde_json's insertion-order map backend for canonicalization regression tests;
run it with `cargo test -p sparq-zk-query --features ordered-json`.
`SPARQ_NOIR_QUERY_SEED` optionally seeds the interpreter differential test; unset, it replays fixed regression seeds. It affects test inputs only.

`method::Compiler` provides `prepare`, `prove` and `verify`. Choose an artifact root outside a Nargo workspace;
`with_crs_path` selects a writable CRS cache. Driver, pin guard and challenge-store contracts are shared.
Keys are cached by plan hash and trusted source. The holder checks the key before reading private inputs.

`Request::new_authenticated` stores the key, issuer-set root, protocol request and bounds.
`prepare_with_credential_quad_bounds` and `Request::new_authenticated_with_quad_bounds`
select distinct ordered slot limits. `Compiler::prove` takes complete `credential::Credential`
inputs with lexicals, signatures and membership. Proof and verification use `credential::SuiteEncoder`.
`Request::new_operator_fixture` constructs an unauthenticated fixture request. Proof routes require authentication.
Use `prepare_with_opening_profile` and
`Request::new_authenticated_with_opening_profile` with the same profile for larger openings; `new_authenticated_with_envelope_and_profile` retains typed envelope
properties as well. `prepare_with_envelope_features` selects the optional consumers required by the stored policy; ordinary preparation selects issuer authorization alone. Oversized lexical forms receive a capacity refusal.

Both profiles open complete credentials and check canonical trust-member membership. Source identities are key-independent. Value consumers check complete active inputs, including rejected rows. Released RDF clears value-key metadata. Overflow refuses.
The verifier reconstructs the plan and constants from its stored request, re-encodes the released RDF answer, and consumes the shared challenge after proof verification and a final validity check.
Existing constructors use listed issuers. For a digest-pinned list or open disclosure use `Request::new_authenticated_with_issuer_policy`.
Both parties validate detached bytes with `with_issuer_evidence`. Open requires `Compiler::verify_with_issuer_decision` over all signing keys. See [issuer policy](../../skills/zk-query-proofs/references/query-method-contracts.md#issuer-policy).
Generate supplied-cell programs from a lowered plan with `codegen::generate_operator_fixture(&plan)`.

The request digest is SHA-256 over RDFC canonical N-Quads of this method's request.
The typed protocol encoding is a named method parameter within that RDF. Public inputs, in order, are request digest, salted input commitment, signature
mode, request bounds, constant cells, index parameters, canonical result, envelope
policy group, ordered credential quad bounds, revealed count/messages/keys and
statement binding. The envelope group carries issuer root/depth, holder flags and issuer list,
status flags and snapshot root/depth, validity flag/time, and freshness flag/earliest creation.
`statement::Layout` generates declarations, reconstructs canonical big endian field
words, and audits the locally compiled ABI. Cells flatten as bound, kind, encoding,
key class, key, datatype, language and credential scope. SELECT tables flatten
padded rows before length. `Request::with_signature_mode(SignatureMode::Revealed)`
adds `signatureMode: "revealed"` to canonical request parameters and changes the request digest.
Omission selects hidden mode. Both modes share a plan and key, and the verifier uses its stored mode.

Hidden mode verifies signatures privately. Revealed mode discloses the issuer key, signature and signed message per slot for native verification. The circuit binds the key and message to each opening and checks issuer membership in both modes. The dataset commitment binds the ordered messages and presentation salt. Reusing disclosures links presentations.

### W3C ecdsa-rdfc-2019

For listed bearer issuers use the Rust Noir compiler with `OpeningProfile::EcdsaRdfc2019(EcdsaBounds { document_bytes, config_bytes })`. Pin `request::ECDSA_SUITE`, the prepared descriptor and the same limits in `Request::new_ecdsa`. For unequal credential limits or custom table sizes pass both preparation overrides to `Request::new_ecdsa_with_bounds`. Approve that plan with `BucketPolicy`. Use `Compiler::prove_ecdsa` and `verify_ecdsa` as in the [answers adapter](../../proof-methods/answers/src/circuit.rs).
Supply `ecdsa::Credential` with RDFC-1.0 Appendix A default-graph N-Quads, canonical single assertion proof configuration (optional `created` as XSD 1.1 dateTime up to 32 bytes, preserving fractional seconds), raw P-256 signature and compressed SEC1 key. The circuit consumes every sorted line into the usual term cells and checks the issuer, verification method and key against the trust tree. It computes SHA-256(config) followed by SHA-256(document). ECDSA verifies the SHA-256 digest of that concatenation. Revealed mode exposes both unsalted hashes, so a verifier can test guesses.
Exact capacities include final line feeds. Document and config bounds are 1–16384 and 1–1024 bytes respectively. Each has a named capacity refusal. This profile uses issuer authorization alone.

`new_authenticated_with_envelope` stores typed policy properties and uses
`envelope_policy::derive` for admission and verifier reconstruction. Time values
are Unix epoch milliseconds. Present-empty holder issuer lists are refused.
The existing `new_authenticated_with_policy` accepts verifier-stored policy words.
Generated programs use the canonical issuer and envelope consumers. `prove_with_envelope`
adds private holder signatures and status paths; `prove` uses empty private evidence.
Both reconstruct public policy from the request. `EnvelopeWitness::check_slots` limits credential evidence to the presented count and holders to plan capacity. Empty presentations require empty evidence.
Leave status lists empty when disabled. Each opening binds its graph and verified-issuer assertion to the same slot.

The agreement ratchet compares native and WebAssembly bytecode and keys for passing plans.
Run `cargo test -p sparq-zk-query --test coverage -- --include-ignored` for the live corpus.
`SPARQ_NOIR_QUERY_PROOF_PROFILE` selects `full` (default) or `smoke` for the
native proof sweep. Hosted CI runs small authenticated and operator controls.
Workflow dispatch with `full_query_proofs` selects the complete core, corpus and proof sweep.
`SPARQ_NOIR_QUERY_EVIDENCE`, unset by default, accepts an external JSONL output path
for native proof-test plans and measurements. Keep the output outside the repository.

A complete answer covers the opened dataset. The holder chooses it unless the verifier supplies an agreed commitment.
`Compiler::with_bucket_policy` replaces the Node catalogue default. A policy miss returns `Error::RowBucketsNotAllowed` before proving.
Interpreter capacity failures return `Error::EvaluationCapacity`. For holder-local details, pass a callback to
`Compiler::with_capacity_diagnostics`. It must implement `UnwindSafe` and `RefUnwindSafe` for `catch_unwind` compatibility.
Successive answers can reveal additional information even with one approved bucket vector.
See the [holder row bucket policy](../../skills/zk-query-proofs/references/query-method-contracts.md#holder-row-bucket-policy).

## 📚 Architecture

See the [query compiler record](../../research/noir-query-compiler.md), [usage contracts](../../skills/zk-query-proofs/references/query-method-contracts.md) and [Lean operator model](../../formal/zk-sparql-lean/README.md).

## License

MIT.
