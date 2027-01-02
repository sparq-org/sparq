# sparq-zk-query

Research grade, externally unaudited, unpublished and opt-in. The default compiler uses Noir and UltraHonk. [Native ACIR](../sparq-zk-acir) uses `Compiler::native` with its own key cache.

## ✨ Compiler contracts

Public bounds select the smallest fitting credential, quad and table buckets. The key reveals capacities and query structure. Private counts cannot change buckets. Overflow stops proof preparation.
Separate public quad limits select the ordered credential-slot buckets. The largest bounds allow four credentials, 256 quads per credential and 64 result rows. A direct scan feeding a private sort, GROUP_CONCAT or keyed GROUP BY reserves the complete public dataset capacity even with smaller explicit table buckets.
`OpeningProfile` selects compact `Solid` bounds, `LongObjects` for holder Multikey lexicals, `Extended` for larger resource identifiers or `Wide` for 256-byte IRIs (including datatypes), 256-byte objects and 128-byte language tags. The plan hash binds these limits and envelope consumers.
[Indexed openings](../../skills/zk-query-proofs/SKILL.md) use `OpeningProfile::Indexed { run, presence }` and the provisional `request::INDEXED_METHOD`. `Plan::opens_scans_by_index` reports whether the plan uses paths or sorted ranges. `Plan::ranges_check_object_keys` reports ranges that fix or bound the object, which `proof-methods/answers` refuses. Other eligible plans open the whole credential.
The compiler follows each [derived term](../../skills/zk-query-proofs/references/noir-expressions.md) through joins and projections and rejects widths above 8192 bytes per component. SUM and AVG promote to float or double only for a float or double member and add in canonical table order. An unbound operand, an expression error or a bound nonnumeric member leaves the total unbound. SUM over no rows is zero, and AVG is zero when no row has a value. For equal values, MIN keeps the first term and MAX the last in canonical input order.
Constants are public parameters. The plan hash binds wiring, schemas, bounds and buckets, envelope consumers, checks, generation mode, constant classes and specialized RDF terms.
Case and floating-point plans bind digests of Unicode mappings and rounding scales generated with the pinned Rust toolchain. Upgrades can change plan hashes. Rebuild the host and catalogue together.

Rows sort lexicographically by term encoding in schema order. Core SCAN uses private `target[D]` and `source[R]` indices to check completeness, uniqueness and the first matching source payload.
Repeated variables match by RDF term identity and keep the first position's payload.
Default scans mask reserved issuer slots. Closed graph scans match graph terms. Subqueries keep the active graph. REDUCED removes duplicates as DISTINCT does.
For a hidden ORDER BY key or sorted slice, the circuit checks the full permutation before projection, DISTINCT and slicing. The circuit checks IEEE rounding against the spelling and compares float and double values exactly with integers and decimals. Dates and dateTimes sort by family, then exact instant, with a missing timezone read as UTC. Complete ties use the canonical term order of the projected columns in schema order (template columns for CONSTRUCT). GROUP_CONCAT preserves direct inline VALUES order and otherwise sorts by the operand’s UTF-8 bytes. A member that is no string or language-tagged literal makes the concatenation unbound. MIN and MAX use the same value order as ORDER BY, breaking equal keys by canonical input order. Blank nodes tie. The engine can choose a different sequence within complete ties or a different GROUP_CONCAT member order. Add a unique secondary sort key when slicing through equal numeric keys such as `1`, `1.0` and `1E0`. Use `trace.release` to include derived strings.
Joins consume one output occurrence per compatible pair. FILTER checks its complete stable subsequence by destination rank. Leading projections preserve row order.
`Answer::encode_for_plan` checks uniqueness, value order with canonical ties, blank-node numbering and computed columns.
Use `Trace::witness_result` for [proved columns](../../research/zk-minimal-disclosure.md). Use `interp::evaluate_with_vocabulary` for supplied cells with lexical reads and `Trace::release` to include computed RDF terms.

Native Noir proves ASK, SELECT and [CONSTRUCT](../../skills/zk-query-proofs/references/query-method-contracts.md#construct-graphs). Pair `QueryForm::Construct` with `ResultContract::GraphRdfc10`.
Use `trace.release(&plan, &vocabulary, &SuiteEncoder)?` before rendering any authenticated witness. It fixes the statement's result digest. For a graph it returns `Answer::Construct { ntriples }` in RDFC-1.0 Appendix A form and prepares the blank labels with the same literal escapes. The plan binds template wiring. The final row bucket times template length must fit 128 pairs. Approve the plan with a custom bucket policy.

OPTIONAL with EXISTS or NOT EXISTS keeps every passing merge or falls back once. BIND preserves signed numeric terms and leaves errors unbound.
Comparisons recompute keys from authenticated integer, decimal, date, dateTime, boolean and string lexicals. Dates and dateTimes compare by instant, and one without a timezone counts as UTC. Ordering a date against a dateTime is an expression error. Identity uses RDF term encoding.
Exact numbers never round to a double: see [the differences from the engine](../../skills/zk-query-proofs/references/noir-expressions.md#differences-from-the-engine).
Equality promotes numbers and compares language strings by text and tag. Values of two kinds, such as a string and a number, are unequal, and ordering them is an expression error.
For two distinct literal terms, an ill-typed literal or an unsupported datatype causes an expression error. So does an `xsd:string` that contains U+0000, U+FFFE or U+FFFF.
Invalid literals and language-tagged strings have no effective boolean value.
[Arithmetic filters](../../skills/zk-query-proofs/references/query-method-contracts.md#closed-graph-fixtures) accept exact XSD integer subtypes in public parameters. Private reads require a supported datatype and lexical length unless the entire cell matches a public parameter. Out-of-range values refuse.

Present one suite in holder order. Each default graph needs one VerifiableCredential root with one issuer IRI and at least one `cred:credentialSubject`. Omit `vcq:verifiedIssuer` throughout.
Both modes reject equal issuer and content pairs (`Error::DuplicateCredential`), even with fresh Merkle salts or ECDSA proof times. Revealed ECDSA exposes the document hash. Merkle content digests stay private.
Indexed profiles require the canonical envelope. Presence and range scans admit one credential per issuer and enforce `run` per scan and credential. Full indexed openings apply the shared issuer and content check.
The default graph merges claims. `GRAPH ?g` ranges over request-scoped credential graphs and the reserved `<https://w3id.org/sparq/vcq#verifiedIssuers>` graph of issuer assertions.

EXISTS and NOT EXISTS carry captures through projection and OPTIONAL into nested tests. The planner refuses observable unordered slices and SAMPLE/MIN/MAX captures. A join can use a group key while returning an unrelated MAX. COUNT and unrelated OPTIONAL labels with LIMIT 1 remain available.

Property paths use the active graph for every step. Zero-length matches use its subjects and objects or an explicit endpoint term.
Sequences and alternatives preserve route multiplicity. Sequence midpoints are local to the join.
Nonempty negated property sets deduplicate endpoint pairs per direction and follow SCAN's payload rule. `+`, `*` and `?` return distinct pairs.
Private step scans cover the dataset by default, including disconnected edges. The reachability table must still fit even when the released answer is smaller.
See the [property path profile](../../skills/zk-query-proofs/references/query-method-contracts.md#property-paths) for capacity and composition limits.

Status paths carry actual bit-tree depth; active paths constrain unused siblings to zero. Admission checks path length before bounded padding. The public accepted-snapshot set depth is separate.

## 🚀 Host contracts

Run `cargo test -p sparq-zk-query`. The default-off `ordered-json` feature selects serde_json's
insertion-order maps for canonicalization tests. Run `cargo test -p sparq-zk-query --features ordered-json`.
`SPARQ_NOIR_QUERY_SEED` optionally seeds the interpreter differential test; unset, it replays fixed regression seeds. It affects test inputs only.

`method::Compiler` provides `prepare`, `prove` and `verify`. Choose an artifact root outside a Nargo workspace;
`with_crs_path` selects a writable CRS cache. Set `SPARQ_BB_PROVER` to a [trusted local prover](../../zk/gpu/README.md) for native proof generation only. It defaults to unset. Keep stock bb on PATH for keys and verification.
Keys are cached by plan hash and trusted source. The holder checks the key before reading private inputs.
The default-off native `provekit` feature adds `Compiler::provekit(root, zk, cli)` for SHA-256 and hiding witness commitments. Both parties need the [pinned CLI with ordered coefficients](../../skills/zk-query-proofs/references/query-method-contracts.md#provekit).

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
mode, request bounds, constant cells, index parameters, canonical result, 32 bytes of the result digest, envelope policy group, ordered credential quad bounds, revealed count and revealed message/key/verification-method/issuer blocks.
The verifier reconstructs every one of them and passes them to proof verification, which refuses a proof made for other values.
The result digest covers the complete released answer, including computed columns, presented order and variable names. `Statement::for_answer` derives it with the plan's commitment hash from `Answer::canonical_result`, on both sides. The circuit range-checks its bytes and reads them nowhere else. The envelope group carries issuer root/depth, holder flags and issuer list,
status flags and snapshot root/depth, validity flag/time, and freshness flag/earliest creation.
`statement::Layout` generates declarations, reconstructs canonical big-endian field words and audits the locally compiled ABI. Cells flatten as bound, kind, encoding, key class, key, datatype, language and credential scope. SELECT and CONSTRUCT tables flatten padded rows before length.
`Request::with_signature_mode(SignatureMode::Revealed)` adds `signatureMode: "revealed"` to canonical request parameters and changes the request digest.
Omission selects hidden mode. Both modes share a plan and key, and the verifier uses its stored mode.

Hidden mode verifies signatures privately. Revealed mode discloses the issuer key, signature, signed message and verification method per slot for native verification. The verifier takes the issuer from the policy entry with that method, or from the record under open issuers, and refuses a record that disagrees with its source. The circuit binds the message, key, method and issuer to the opening in the same slot and checks issuer membership in both modes. A request with only an issuer root names no issuers and refuses revealed mode. The dataset commitment binds the ordered messages and presentation salt. Reusing disclosures links presentations.

### W3C ecdsa-rdfc-2019

For listed bearer issuers use the Rust Noir compiler with `OpeningProfile::EcdsaRdfc2019(EcdsaBounds { document_bytes, config_bytes })`. Pin `request::ECDSA_SUITE`, the prepared descriptor and the same limits in `Request::new_ecdsa`. For unequal credential limits or custom table sizes pass both preparation overrides to `Request::new_ecdsa_with_bounds`. Approve that plan with `BucketPolicy`. Use `Compiler::prove_ecdsa` and `verify_ecdsa` as in the [answers adapter](../../proof-methods/answers/src/circuit.rs).
Supply `ecdsa::Credential` with RDFC-1.0 Appendix A default-graph N-Quads, canonical single assertion proof configuration (optional `created` as XSD 1.1 dateTimeStamp, with `Z` or an offset, up to 32 bytes, preserving fractional seconds), raw P-256 signature and compressed SEC1 key. The circuit consumes every sorted line into the usual term cells and checks the issuer, verification method and key against the trust tree. It computes SHA-256(config) followed by SHA-256(document). ECDSA verifies the SHA-256 digest of that concatenation. Revealed mode exposes both unsalted hashes, so a verifier can test guesses.
Exact capacities include final line feeds. Document and config bounds are 1–16384 and 1–1024 bytes respectively. Each has a named capacity refusal. This profile uses issuer authorization alone.

`new_authenticated_with_envelope` stores typed policy properties and uses `envelope_policy::derive` for admission and verifier reconstruction. Time values are Unix epoch milliseconds. Present-empty holder issuer lists are refused.
The existing `new_authenticated_with_policy` accepts verifier-stored policy words.
Generated programs use the canonical issuer and envelope consumers. `prove_with_envelope`
adds private holder signatures and status paths; `prove` uses empty private evidence.
Both reconstruct public policy from the request. `EnvelopeWitness::check_slots` limits credential evidence to the presented count and holders to plan capacity. Empty presentations require empty evidence.
Leave status lists empty when disabled. Each opening binds its graph and verified-issuer assertion to the same slot.

The agreement ratchet compares native and WebAssembly bytecode and keys for passing plans.
Run `cargo test -p sparq-zk-query --test coverage -- --include-ignored` for the live corpus.
`SPARQ_NOIR_QUERY_PROOF_PROFILE` selects `full` (default) or `smoke` for the native proof sweep. Hosted CI runs small authenticated and operator controls.
CI checks agreement on a representative selection of the passing plans after merges.
Workflow dispatch with `full_query_proofs` runs the complete core, corpus, agreement and proof sweep in shards.
`SPARQ_NOIR_QUERY_EVIDENCE`, unset by default, accepts an external JSONL output path for native proof-test plans and measurements. Keep the output outside the repository.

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
