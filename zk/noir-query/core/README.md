# Noir query core

Research-grade, externally unaudited credential gadgets for the query-method
programme. The Merkle and P-256 openings share the term and operator gadgets.

For `ecdsa-rdfc-2019`, `rdfc.nr` consumes the complete default-graph document
and single assertion proof configuration in canonical N-Quads. It checks lexical
hints, delimiters, escapes, strict line order and the exact end position.
`ecdsa.nr` hashes both byte streams, authorizes the issuer and binds the P-256
key and message in hidden and revealed modes. Run
`nargo test rdfc:: ecdsa::` here for the parser and authorization controls.

Use nargo `1.0.0-beta.21` and bb `5.0.0-nightly.20260324`. Run `nargo test`
here. Nargo manifests use the repository convention `>=1.0.0`; this compiler
rejects prerelease version requirements. The live Rust test checks the exact beta
and compiler commit, and the toolchain workflow pins the binaries. Git dependencies
are pinned by tag. Hashing and
Schnorr verification reuse the existing compose core; older methods are unchanged.

See [suite usage](../../../skills/merkle-credentials/SKILL.md) for constructors,
key-checked cells and the public-value contract. Raw term openings are entry-point
witnesses; `TermCell` and `KeyCheckedCell` are internal validated values produced
by the constructors, not ABI witness types.
Their private empty-storage marker makes opaque cells invalid as ABI witnesses.
Construct them in constrained code; do not obtain them from hints.

For terminal DISTINCT and REDUCED, `ops_core::released_set` checks both
inclusions after converting blanks to release-local labels. The verifier
checks uniqueness, order and any computed columns before acceptance.
Internal DISTINCT still checks duplicate elimination in the circuit.

Scan, join, DISTINCT, sameTerm, parameters and released terms use
`TermCell::identity()`; blank nodes additionally compare credential scope.
`enc()` stays for commitments; value consumers keep full key checks. The identity
hash shares the complete lexical/datatype/language frame with the keyed encoding.
Padding has zero identity; the default graph and synthetic credential graph names
reuse their existing fixed or domain-separated key-free encoding.

For caller-selected backing bounds use
`suite_entry::BoundedTermOpening<L, D, G>`, `open_bounded_cell(raw, scope)` and
`open_bounded_quads(raw_quads, scope)`. Runtime lengths remain witnesses and all
backing bytes after each length must be zero. Absent openings require every raw
field to be zero. The existing fixed-metadata opening API remains compatible.

`term::open_key_checked(raw, scope, expected_dt)` returns an opaque
`KeyCheckedCell` directly from a bounded raw literal opening. It shares the initial
lexical hash and checks the datatype and full recomputed key. Use a fixed pinned
datatype identifier to omit unrelated parsers. `recompute_key_for` remains
available for opening an existing cell. No unchecked checked-cell constructor is
exposed.

To share literal framing across fixed-datatype branches, call
`term::open_literal_for_key_check(raw, scope) -> OpenedLiteral<L>` once, then
`term::check_literal_key_for(opened, expected_dt) -> KeyCheckedCell` in each
arm with a fixed pinned identifier. The opaque object privately binds the cell
to its exact lexical vector and rejects nonliterals; its `cell()` getter does
not establish a key check. It is ABI-sealed and has no unchecked constructor
or lexical setter. `open_key_checked` delegates to the same pair.

Hidden credential mode has public issuer-key coordinates and agreed configuration
digest halves, and no public output. Revealed mode has public issuer-key coordinates and agreed configuration
digest halves and outputs the salted signed message. Neither exposes the tree
salt, unsalted quad hashes or the root. Salt is a canonical private field element.

The detached evaluator's SHA-256 module remains a frozen second copy. The new
Rust suite owns the source for new callers and pins all Noir globals.

Call `suite::{open_credential_hidden, open_credential_revealed}` with raw quad
openings, raw creation/method openings, the public key and a caller-fixed dataset
position. The implementation in `suite_metadata` produces `OpenedCredential`;
its fields cannot be supplied as entry-point witnesses. Getters expose the
verified table, root, message, creation, verification method/key and complete
singleton property reads. `credential_subject`, `valid_from` and `valid_until`
read the authenticated table. `open_time` yields exact UTC milliseconds or an
explicit unknown value. The envelope refuses a required check on unknown time.

For tables already built by constrained term constructors, use
`suite::{open_credential_hidden_from_quads, open_credential_revealed_from_quads}`.
They take internal quad cells followed by the original salts, count, configuration,
raw metadata, key and dataset-position arguments. The shared authentication
relation checks the complete tree and every bound blank node's credential scope.
Hidden mode additionally checks the signature. Quad lexical bytes are not reopened.

For compact generated witnesses, call
`suite::{open_bounded_credential_hidden, open_bounded_credential_revealed}`.
They accept `BoundedTermOpening<L, D, G>` quad cells and
`BoundedTermOpening<C, D, G>` / `BoundedTermOpening<V, D, G>` creation and method
openings. Their remaining arguments and authenticated return value match the
existing entry points. All lengths remain witnesses; all backing padding is
checked. Choose capacities from the credential profile and emit independent
credential calls directly in generated wiring. The general cell/table
constructors retain their existing behavior; RDF-role specialization is private
to complete credential openings.

When a few quads need a longer lexical bound, call
`suite::{open_bounded_credential_mixed_hidden, open_bounded_credential_mixed_revealed}`.
They take `S` short rows at `BoundedTermOpening<L, D, G>`, `K` long rows at
`BoundedTermOpening<LL, D, G>` and a private `long_index: [u32; K]` with `S + K = N`.
Long indices strictly increase below `N`; an unused long slot is a padding row at
the trailing indices. Short rows fill the remaining tree positions in order, so the
leaves, root and returned `OpenedCredential<N>` equal the uniform opening. A quad
too long for the short bound needs a long slot; otherwise no proof exists.

To skip term bytes, call `suite::{open_digest_credential_hidden,
open_digest_credential_revealed}` with `DigestQuadOpening` rows: subject, predicate
and graph are `ResourceDigest { bound, kind, framed }`, where `framed` is the term's
`TERM_DOMAIN` hash over its typed byte frame. The object is an `ObjectDigest`, which
adds `key`, `key_class`, `dt` and `lang`. Creation time and verification method
enter the same way. Pass the creation time's text as `Some` when a check reads the
instant; with `None` it is unknown and such a check refuses. The signed root binds
`P(kind, framed, key)`, so leaves, root and identities equal the byte opening. The
key class, datatype and language of a literal are claims until a read opens the
literal's bytes.

Use `open_status_index` for decimal string indices, `open_status_purpose` for
literal purposes, and `open_multikey` for the private codec. Synthetic credential
graph names come from `term::credential_graph` and include the request digest and
fixed dataset position under a dedicated domain. Ordinary blank-node identity
also includes the credential scope.

Fixed datatype/language/vocabulary identifiers are literal fields pinned against
Rust. Byte packing stores field words outside predicates; tree reductions visit
each level's actual width. Generated wiring should assign a completed quad to its
output table outside the count predicate, avoiding selection of the whole table.

The expression modules expose `(Lane<T>, is_error)`, with a distinct capacity
channel. Call `filter_accept` at a FILTER root. The term-opening contract binds
scalar values to authenticated lexical openings and recomputed keys.

The operator dataset carries triple rows, active flags and parallel graph names.
Suite conversion obtains presentation-local graph names from the shared term
constructor. The envelope integration can call `ops_core_suite::authenticate`,
check its returned opaque suite object, and pass it to `from_authenticated`.
`append_verified_issuer` consumes the envelope-authenticated issuer cell and adds
an assertion to the reserved `vcq:verifiedIssuers` named graph. Constant-list evaluation uses `evaluate_indexed` with
the public active-length index. Canonical policy consumption uses the envelope module; graph
dispatch retains its own admission contract.

Both whole-document suites check for a single VerifiableCredential root with an
issuer IRI and at least one `cred:credentialSubject`. They exclude the reserved
issuer predicate throughout the signed graph. Each plan uses one suite.
`ops_core_statement::check_suite_dataset` compares the issuer and content of
each occupied pair. Complete Merkle uses `credential_content::digest` over the
count and ordered unsalted hashes. ECDSA uses two big-endian 128-bit halves of
the document hash. The dataset commitment still uses the ordered messages.
`check_suite_dataset_poseidon2` is the same check for a plan with the Poseidon2
commitment. It accepts only the canonical encoding of the digest.

The `ops_core_profile` adapter holds raw witness structs and normalization only.
Its `QuadOpening` carries every term by digest: subjects and predicates as
`ResourceDigestOpening`, the object as `ObjectDigestOpening` with its comparison key
and literal metadata. The proof metadata uses the same two forms. Normalization derives bound flags and the default graph.
The signed leaf binds kind, framed digest and key. The key class, datatype and
language of a literal cell remain claims until `ops_core_reads::check_profiled`
or `ops_lexical::check_read` opens the literal's bytes, which every consumer
of those values does on all active rows. Consumers of term identity need no read.
Envelope wiring shares `authenticate_profile_bounded_mode`'s opaque suite
object and converts it through `convert_authenticated` after policy checks.

Packing combines short checked chunks into the unchanged field-word encoding.
Its private split hint is checked by an exact quotient/remainder relation and
short ranges; padding is enforced by exact division with a bounded quotient.

Resource-only openings may use empty datatype and language backing capacities
when assembled from ABI-safe raw witnesses inside constrained code. Empty
datatype capacity excludes literals; the constructor still checks metadata and
canonical backing padding. Term identifiers and the byte encoding remain pinned.

The generated query wiring uses `ops_core_envelope::open_slot_selected` and the shared
public-policy consumer. It accumulates holder coverage before checking holder
signatures and passes the returned issuer to `append_verified_issuer`.
`authenticate_profile_bounded_mode` returns the same opaque suite opening for
later envelope checks. It calls the shared Schnorr verifier in hidden mode;
revealed mode binds the opening's message, suite signer encoding and covered
verification method to the slot's public `RevealedWords` and requires the unused
signature witness to be zero. The envelope consumer binds the fourth word to the
issuer that it checked. Global mode flags bind the revealed count and the padding
of all four blocks. The statement binder also folds the 32 result-digest bytes,
which no other constraint reads. Legacy hidden-only wrappers
retain their existing signatures. The native `Compiler` and Node API support both
modes. The query crate rebuilds the public layout from the stored request and checks
revealed signatures on the host. `ops_core_expr::temporal_payload` is the shared
packed-time adapter for operator consumers and retains the exact zero-tail constraint.

## Canonical table outputs

Indexed SCAN uses private target and source arrays to check that every matching
source binding is present and every active output has a matching source.
Bindings are unique. The first matching source fixes each output payload.
In indexed, closed and substitution scans, the first position of a repeated
variable supplies its payload. Every occurrence must match the same RDF term.
Negated property sets scan the surviving endpoint pairs in subject then object order.

A gadget reads a row by its position instead of comparing it with every row.
The positions are private witnesses of the gadget, chosen by an unconstrained
function, and the constraints leave one choice. A small table still compares all
positions, a larger one is a memory.

`table::assert_sorted` serves projection, UNION and SELECT. The output is in
canonical order, so equal rows are neighbours, and the positions of equal
neighbours rise. No input row can appear twice, and the equal counts leave none
out. `table::assert_subsequence` serves FILTER, MINUS, EXISTS and slices: all
positions rise, and the counts agree. A leading-column projection keeps the
order of its input, so `table::assert_ordered` compares the rows in place. Every
relation binds the complete payload, the padding, the cardinality and the
capacity. The reference interpreter's order is unchanged.

JOIN first counts the matches of every left row. `classes` numbers the equal
keys of both sides, so a count is one read. Tables without a common bound key
compare all pairs. Each output row names its pair and has the terms of both
rows. The pairs of equal output rows rise, and the number of output rows is the
number of matches, so every pair occurs once. An undersized output refuses.
Grouping reads the group of each row in the same way. It is the only group that
the row can have, because the output holds each key once.

Table order compares canonical field values. `ascent` adds up the steps from one
key to the next. If the sum is below the modulus, no step can have wrapped.

A computed column, a comparison and an ORDER BY key read each hidden term once,
in the table that first holds it. A join carries the reading to its rows through
the checked pairs. `ops_position` and `ops_order_key` hold a value as a few
field words, so that a comparison of two rows does not read their bytes again.

The class-aware temporal scalar helper constrains the bounded word that
reconstructs its checked key and header. This also enforces the key's zero tail;
the older byte-based extraction entry point remains available.

The property path gadget checks all single-step and zero-length seeds against
the canonical endpoint table. Repetition also checks that every one-step
extension is present. It propagates reachability from the seeds through that
checked table, which rules out unsupported pairs even when they form a cycle.
An undersized table fails the seed or extension check. Endpoint identity uses
the authenticated term encoding and credential scope, and each cell's payload
comes from the explicit seed or the first matching active graph node.
The dataset view passed to the gadget masks rows outside the active graph.
Default path views mask the reserved issuer slots. Named path views use the
selected credential or issuer graph slot. Negated property sets mask excluded
predicates, then use the closed scan relation to check distinct endpoint bindings.
Endpoint comparisons reopen lexical values at their consumer's read site.

Plain-string equality classifies its operands from the authenticated datatype
before value-key guards; identity-only comparison does not inspect unused keys.
Language strings compare by lexical form and tag. Numeric promotion still applies.
Plain strings compared with numbers, dates or booleans produce an expression
error. Language strings compare unequal to numbers or plain strings. For two
distinct literal terms, an ill-typed literal or an unsupported datatype causes
an expression error. Equality and IN check every typed key against its lexical
form even when a constant belongs to a different family.

Closed FILTER membership (`ops_closed_expr::membership`) is separate from those
identity-string reads: at a FILTER's top-level AND/OR only, `?v = c` and
`?v IN (c...)` over IRI or simple-literal constants test bound plus `same_term`
against public constants. Error and false both reject there, so it opens no
value and has no read site. NOT, BIND and released booleans keep the value
comparison.

The converted operator view exposes `rows()`, `active()`, `message()` and `graph()`.
Its private construction marker excludes it from entry-point witnesses and external
struct construction. Generated slots return that view after their envelope checks.

`ops_core::named_view(dataset)` retains the rows and graph cells and masks activity
to named rows. Generated GRAPH scans use that view, including the issuer rows in
`vcq:verifiedIssuers`. Default scans, including correlated default scans, use the
range holding only authenticated credential claims.

The raw status adapter carries each evidence row's actual private depth to
`envelope::check_status_bounded`. It uses the shared bounded path and snapshot
relation; the accepted-set depth remains a separate public policy value.
Scalar read sites share `open_literal_for_key_check` before fixed-datatype dispatch;
full-cell association and canonical unused/backing padding remain constrained.
