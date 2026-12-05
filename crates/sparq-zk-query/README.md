# sparq-zk-query

Research grade Noir query compiler; not externally audited, unpublished and opt-in.

## ✨ Compiler contracts

Public request bounds choose the smallest fitting credential, quad and table buckets.
The key reveals capacities and query structure. Private counts cannot select another bucket; exceeding a bound yields a named refusal, never truncation.
Separate public quad limits choose the ordered credential-slot buckets. `OpeningProfile` selects compact
`Solid` bounds, `LongObjects` for holder Multikey lexicals, or `Extended` for larger resource identifiers.
The request stores selected opening bounds and optional envelope consumers; the plan hash commits both.

Constants are public parameters. Plan encodings include parameter kinds, wiring, schemas, orders,
capacities, the generation mode and each expression constant's datatype class, but no values or
variable names, so equal plan hashes generate identical programs. Constant membership lists use a
fixed parameter block and public active length; values and list lengths preserve the shape.
Rows use lexicographic term encoding order in schema order. Core SCAN uses private `target[D]` and `source[R]`
indices to check completeness, uniqueness and the first matching source payload. Closed graph scans use a separate relation.
Joins consume one output occurrence per compatible pair. FILTER checks its complete stable subsequence via destination ranks.
Leading projections preserve order. Other projections and SELECT check stable permutations. DISTINCT collapses adjacent identical rows.

The expression dispatcher uses the shared comparison, boolean and membership
gadgets. Its value, SPARQL error and capacity channels remain separate. Capacity is
asserted at the expression root and cannot be absorbed as a SPARQL error.
Value consumers admit integer, decimal, date, dateTime, boolean and string datatypes.
Identity operations use the authenticated kind, lexical form, datatype and language.
Unsupported value datatypes, excess bytes and value ranges receive named refusals.

Each credential gets a request-scoped named graph and a default `vcq:verifiedIssuer` assertion.
GRAPH reads authenticated named facts; default and correlated scans read the complete merge.
Target execution and proof evidence remain separate from lowering and source generation.

Status paths carry actual bit-tree depth; active paths constrain unused siblings to zero. Admission checks
path length before bounded padding. The public accepted-snapshot set depth is separate.

## 🚀 Host contracts

Run `cargo test -p sparq-zk-query`. The default-off `ordered-json` feature selects
serde_json's insertion-order map backend for canonicalization regression tests;
run it with `cargo test -p sparq-zk-query --features ordered-json`.
`SPARQ_NOIR_QUERY_SEED` optionally seeds the interpreter differential test; unset, it replays fixed regression seeds. It affects test inputs only.

`method::Compiler` provides `prepare`, `prove` and `verify`. Choose an artifact root outside a Nargo workspace;
`with_crs_path` selects a writable CRS cache. Driver, pin guard and challenge-store contracts are shared.
Keys are cached by plan and trusted source; request-key comparison precedes reading private inputs.

`Request::new_authenticated` stores the key, issuer-set root, protocol request and bounds.
`prepare_with_credential_quad_bounds` and `Request::new_authenticated_with_quad_bounds`
select distinct ordered slot limits. `Compiler::prove` takes complete `credential::Credential`
inputs with lexicals, signatures and membership. Proof and verification use `credential::SuiteEncoder`.
`Request::new_operator_fixture` constructs an unauthenticated fixture request. Proof routes require authentication.
Use `prepare_with_opening_profile` and
`Request::new_authenticated_with_opening_profile` with the same profile for larger openings; `new_authenticated_with_envelope_and_profile` retains typed envelope
properties as well. `prepare_with_envelope_features` selects the optional consumers required by the stored policy; ordinary preparation selects issuer authorization alone. Oversized lexical forms receive a capacity refusal.

The current suite profile opens complete credentials and checks canonical
trust-member membership. Source identities are key-independent. Value consumers check complete active inputs, including rejected rows. Released RDF clears value-key metadata. Overflow refuses.
The verifier reconstructs the plan and constants from its stored request, re-encodes the released RDF answer,
and consumes the shared challenge after proof verification and a final validity check.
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

The hidden circuit computes the signed digest and checks the issuer signature privately.
Revealed mode discloses each credential's issuer Schnorr signature, signed digest word and
signer public key in slot order, linking presentations that reuse the credential. The verifier
checks each signature natively. The circuit binds the digest and key encoding to the opening
and checks membership against the verifier's issuer root. Credential openings, presentation salts
and query traces are private in both modes. Hidden mode also keeps per-slot signer keys private.
The dataset commitment binds ordered authenticated suite messages under a method
domain and presentation salt, separately from the detached evaluator's profile.

`new_authenticated_with_envelope` stores typed policy properties and uses
`envelope_policy::derive` for admission and verifier reconstruction. Time values
are Unix epoch milliseconds. Present-empty holder issuer lists are refused.
The existing `new_authenticated_with_policy` accepts verifier-stored policy words.
Generated programs use the canonical issuer and envelope consumers. `prove_with_envelope`
adds private holder signatures and status paths; `prove` uses empty private evidence.
Both reconstruct public policy from the stored request. Each credential opens once;
its named graph and default verified-issuer assertion share one fixed slot index.

Host planning, lowering, interpretation, generation, layout, requests and presentations build for WebAssembly.
`method::Prepared`, `method::Presentation`, `Request::plan` and `Answer::release` are portable; Compiler is native.
Authenticated Node delivery follows the native catalogue and prover-backend decision.
The agreement ratchet compares native/WebAssembly bytecode and keys for each passing
operator plan, XPath plans included; committed manifests load unchanged.
Run native execution with `cargo test -p sparq-zk-query --test execution -- --ignored`, or use
`cargo test -p sparq-zk-query -- --include-ignored` for the full live suite.
`SPARQ_NOIR_QUERY_PROOF_PROFILE` selects `full` (default) or `smoke` for the
native proof sweep. Hosted CI runs small authenticated and operator controls.
Workflow dispatch with `full_query_proofs` selects the complete core, corpus and
proof sweep with its default seed set. Differential execution checks operator
fixtures; authenticated altered-witness controls run separately.
`SPARQ_NOIR_QUERY_EVIDENCE`, unset by default, accepts an external JSONL output path
for native proof-test plans and measurements. Keep the output outside the repository.

A complete answer is relative to the opened dataset. Without a verifier-agreed
commitment the holder chooses that dataset. Repeated questions can reveal more
through their answers; the holder service supplies the policy hook.

## 📚 Architecture

See the [query compiler record](../../research/noir-query-compiler.md) and
[usage contracts](../../skills/zk-query-proofs/references/query-method-contracts.md).

## License

MIT.
