# sparq patches on top of spargebra 0.4.6

This tree started as a byte-identical copy of the `spargebra-0.4.6` sources from
crates.io (the only non-upstream change in the base commit is a `[workspace]`
table in `Cargo.toml`, required for the `[patch.crates-io]` path patch).

Patches **§1–§6** are surgical spec-conformance parser fixes, each verified
against the W3C SPARQL test suite (w3c/rdf-tests @ `f25dbc0`) and prepared as an
upstream PR against oxigraph/oxigraph — see `docs/upstream-proposals.md` at the
repo root. Patches **§7–§11** are sparq-local (a build guard, DoS hardening, a
custom-aggregate fix, a vendor extension, and guest portability); §10 is explicitly *not* an
upstream candidate. Retiring this tree therefore takes more than an upstream
release — see the release watch below.

## Published as `sparq-spargebra`

Published sparq crates must keep these patches (§8 is a security control, §10 is load-bearing
for `sparq-engine`), and a `[patch]` section never reaches crates.io consumers. So this tree
is published as **`sparq-spargebra`** (library name still `spargebra`), and the workspace
dependency is `spargebra = { package = "sparq-spargebra", version = "0.4.8", path =
"vendor/spargebra", .. }`. Third-party crates that name upstream `spargebra` (oxigraph and
friends in the bench/differential harnesses) reach it through the unpublished re-export shim
`vendor/spargebra-shim`, which the root `[patch.crates-io]` points at. The fork is versioned
independently of the workspace. Changes can share an unpublished fork version.
For changes after publication, bump the fork version and workspace requirement, then
publish the fork by hand (docs/release.md §4) before the release that needs it.
The detached bench/* and zk/xpath workspaces point their own `[patch.crates-io] spargebra`
at the same shim.

## Upstream release watch (bead `sq-98w7z.8`)

Re-check with **`python3 scripts/check-spargebra-release.py`** (exit `0` = still
blocked, `10` = released, `2` = indeterminate). Append a dated row here each
time the bead is picked up.

| checked | newest stable `spargebra` on crates.io | upstream main | verdict |
|---|---|---|---|
| 2026-06-11 | 0.4.6 | fixes on main, unreleased (`dabda10`, `c29be03`) | blocked — keep tree |
| 2026-07-27 | **0.4.6** (unchanged) | `lib/spargebra` = `0.5.0-dev` | blocked — keep tree, re-deferred |
| 2026-10-05 | **0.4.7** | not re-checked | keep tree: §7–§10 are sparq-local, so the fork ships as `sparq-spargebra`; rebasing onto 0.4.7 is a follow-up |

**2026-07-27 check.** No release above 0.4.6 exists. Evidence: the crates.io
sparse index tops out at `0.4.6` (every higher entry is a pre-release of an
*older* line); oxigraph's released tag `v0.5.9` still ships `lib/spargebra` at
version `0.4.6`; upstream `main` set the crate to `0.5.0-dev` on 2026-07-19
(`a3d8311e`). The six conformance fixes remain unreleased, so the published
crate is still buggy and this tree stays.

Three findings that change the shape of the eventual retirement — the bead's
original scope line (`vendor/spargebra/**` + the root patch table + `Cargo.lock`)
is **incomplete**:

1. **13 manifests depend on this tree, not 1.** The root `Cargo.toml` uses
   `[patch.crates-io]`, but `bench/*` (11 manifests) and
   `zk/xpath/differential` are *separate workspaces* that the root patch table
   never reaches — each pins `path = ".../vendor/spargebra"` directly and has to
   be repointed at the registry version by hand.
2. **The next release is `0.5.0`, not `0.4.7`** — a semver-major bump. The root
   requirement `spargebra = { version = "0.4", … }` will not resolve it, and
   spargebra 0.5.0 will pull a newer `oxrdf` than this tree's `=0.3.3` pin.
   Since `spargebra::Query` embeds oxrdf term types across every crate seam, a
   duplicate `oxrdf` major in the lock is a hard type error, not a warning.
3. **§7–§10 have no upstream home.** An upstream release does not make this tree
   droppable by itself: each sparq-local patch must be re-landed on the release,
   upstreamed, or consciously dropped along with its dependents. §8 (parser
   recursion-depth cap) guards the unauthenticated `/sparql` endpoint against
   stack-overflow DoS (threat-model B2 / T-PARSE-DoS, bead `sq-v5dg`), so
   dropping it silently is a security regression; §10 (`MULTIPLICITY()`) is
   depended on by `sparq-engine` evaluation.

The invariant is unchanged: after unvendoring, the W3C conformance ratchet
(`ci.yml` → `conformance`, currently 0-fail) must not regress. A new failure
means the release is missing a fix — keep the tree and report it upstream.

## 1. Reject nested aggregate functions

- **Spec**: SPARQL 1.2 Query §18.3.4.1 *Grouping and Aggregation* — the
  aggregation step replaces each aggregate `R(args; scalarvals)` found in
  SELECT/HAVING/ORDER BY with a fresh `agg_i`; no derivation in the algorithm
  (or in §11.4's projection conditions) admits an aggregate inside another
  aggregate's argument. The suite states it directly:
  `mf:comment "The expression argument of an aggregate function can not
  contain an aggregate function."`
- **Test**: `sparql12/syntax#nested-aggregate-functions` (NegativeSyntaxTest,
  `SELECT (COUNT(COUNT(*)) AS ?c) WHERE {}`) — accepted before, rejected after.
- **Fix**: `ParserState::new_aggregation` already replaces each parsed
  aggregate with a synthetic random-named variable. A nested aggregate
  therefore surfaces as one of those synthetic variables inside the argument
  of the aggregate being registered: walk the argument expression
  (`mentions_aggregate_variable`) and error out when one is found. Synthetic
  names are 128-bit random hex, so user variables cannot collide; sub-SELECTs
  push their own aggregate scope, so legal aggregates inside `EXISTS
  { { SELECT ... } }` are unaffected (the walker does not descend into
  `Expression::Exists`).

## 2. Reject literals / triple terms in the subject position of an expression triple term

- **Spec**: SPARQL 1.2 Query §19.7 grammar production
  `[138] ExprTripleTermSubject ::= iri | Var` (an RDF 1.2 triple term subject
  is an IRI or blank node, so the grammar excludes literals and nested triple
  terms from the subject slot). spargebra instead reused
  `ExprTripleTermObject` ([139], which allows `RDFLiteral | NumericLiteral |
  BooleanLiteral | ExprTripleTerm`) for the subject, accepting the invalid
  forms. The data (`TripleTermData`, [127]) and pattern paths already
  enforced the restriction — only the expression path was loose.
- **Tests**: `sparql12/syntax-triple-terms-negative#tripleterm-subject-03`
  (*Triple term in the subject position of a triple term (expression)*,
  `BIND( <<( <<(:s :p :o )>> :q :z )>> AS ?X )`) and `#tripleterm-subject-06`
  (*Literal in the subject position of a triple term (expression)*,
  `BIND( <<( "literal" :q :z )>> AS ?X )`) — both NegativeSyntaxTest,
  accepted before, rejected after.
- **Fix**: `ExprTripleTermSubject` now derives exactly `iri | Var` instead of
  delegating to `ExprTripleTermObject`.

## 3. Longest-match tokenization: `<` starting an IRIREF token is not the less-than operator

- **Spec**: SPARQL 1.2 Query §19.7 (same note in SPARQL 1.1 §19.8), note 3:
  *"When tokenizing the input and choosing grammar rules, the longest match is
  chosen."* In `FILTER (?x<?a&&?b>?y)` the characters starting at `<` form a
  valid IRIREF token (`<?a&&?b>` — none of ``<>"{}|^`\`` or #x00–#x20 occur
  inside), so the input tokenizes as `?x`, IRIREF, `?y`, which has no parse —
  the document is a syntax error. The suite's comment in `syn-bad-26.rq`:
  *"longest token rule means this isn't a '<' and '&&'"*. spargebra's
  scannerless grammar happily read `<` as less-than and accepted the document.
- **Test**: `sparql10/syntax-sparql3#syn-bad-26` (NegativeSyntaxTest) —
  accepted before, rejected after. All other syntax suites (1.0/1.1/1.2,
  including every `<`-comparison with whitespace and `?x<<http://iri>` forms,
  where the second `<` terminates the IRIREF scan) are unchanged.
- **Fix**: the `"<=" / "<"` alternative of `RelationalExpression_inner` now
  carries a negative lookahead `!IRIREF_TOKEN()`, where `IRIREF_TOKEN` is the
  IRIREF terminal exactly as tokenized ([172]). The guard also covers `<=`
  (`<=?a>` is likewise the longer IRIREF token), keeping tokenization
  consistent.

## 4. Accept reuse of an earlier SELECT-expression variable in an aggregating query

- **Spec**: SPARQL 1.2 Query §11.4 *Aggregate Projection Restrictions* — every
  variable occurrence in projection/SELECT expressions of a grouping query
  level must satisfy one of three conditions, the third being *"the variable
  is introduced by an earlier SELECT expression in the same SELECT clause"*.
  spargebra validated SELECT expressions in aggregating queries against only
  the WHERE-visible variables, so the legal
  `SELECT (COUNT(?v) AS ?count) (?count + 1 AS ?countPlusOne)` was rejected
  with *"The SELECT contains an expression with a variable that is unbound"*.
- **Test**: `sparql12/grouping#select-variable-reuse` (*Reuse of SELECT
  variable in an aggregating query*, QueryEvaluationTest) — failed at parse
  before, passes end-to-end after.
- **Fix**: `build_select` adds each select-expression alias to the visible set
  after emitting its `Extend`, so later expressions in the same SELECT clause
  see it. The "SELECT overrides an existing variable" check reads the same
  set, so rebinding an alias stays an error (matching §18.3.4.4: *"var must
  not appear in VS nor in PV"*).

## 5. Match the boolean keywords case-insensitively

- **Spec**: SPARQL 1.2 Query §19.7 note 1 (same note in SPARQL 1.1 §19.8):
  *"Keywords are matched in a case-insensitive manner with the exception of
  the keyword 'a'"* — `true`/`false` are keyword terminals of the grammar
  (`BooleanLiteral`, [173]), and §4.1.2 maps the token to a literal of
  datatype `xsd:boolean`. `TRUE`/`False` therefore denote the boolean
  literals with the canonical lexical forms `"true"`/`"false"` (the suite's
  comment: *"Boolean keywords are case insensitive, and produce valid boolean
  literals"*).
- **Test**: `sparql10/expr-builtin#case-insensitive-booleans`
  (QueryEvaluationTest, `SELECT (TRUE as ?t) (False as ?f) {}` expecting
  `"true"`/`"false"^^xsd:boolean`) — parse error before, passes after.
- **Fix**: `BooleanLiteral` uses the grammar's case-insensitive keyword
  matcher `i()` and always emits the lowercase lexical forms. Every
  alternation tries `iri()` before `BooleanLiteral`, so prefixed names with a
  `true`/`false` prefix (e.g. `true:x`) are unaffected.

## 6. `OPTIONAL { { P FILTER(F) } }`: do not hoist the nested group's filter

- **Spec**: SPARQL 1.2 Query §18.3.2 (same in SPARQL 1.1 §18.2.2) — the
  working group notes the SPARQL 1.0 ambiguity for `OPTIONAL { { ... FILTER
  (...?x...) } }` and resolves it: *"Applying the simplification step after
  all the translation of graph patterns is the preferred reading."* Under
  that reading, when the OPTIONAL translation (§18.3.2.6) runs, the doubly
  braced group is still `Join(Z, Filter(F, A))` — not the `Filter(F, A)` form
  — so `F` must NOT become the LeftJoin expression (where it would see the
  left side's bindings). spargebra's `new_join` simplifies `Join(Z, A) = A`
  eagerly during parsing, making the group indistinguishable from a top-level
  filter and hoisting `F`. The W3C manifest includes ONLY the
  `-not-simplified` variant of the test pair ("Preferred reading and SPARQL
  1.1"); the `-simplified` variant is commented out.
- **Test**: `sparql10/optional-filter#dawg-optional-filter-005-not-simplified`
  (QueryEvaluationTest, `expr-5.rq`) — failed before (the hoisted
  `?title = "TITLE 2"` saw the outer `?title` binding and kept a `?price`),
  passes after (the filter's `?title` is unbound inside the nested group, so
  the inner pattern yields nothing and OPTIONAL adds no bindings).
- **Fix**: `GroupGraphPatternSub` keeps the spec's pre-simplification shape:
  when a group has no FILTER clause of its own but its body reduced to a bare
  `Filter` (i.e. the filter bubbled up from a nested group), it returns
  `Join(Z, Filter(F, A))` instead. Groups with their own top-level FILTER
  still translate to `Filter(F, A)` and keep hoisting, per §18.3.2.6.

## 7. Manifest: pin `rand` to 0.9 (wasm build guard — not an upstream change)

- **Why**: upstream declares `rand = ">=0.8,<0.10"`. The published
  spargebra 0.4.6 artifact resolves that to rand 0.9 (getrandom 0.3). As a
  `[patch.crates-io]` *path* dependency this manifest re-resolves inside the
  sparq workspace instead, and cargo unifies the range onto the lockfile's
  pre-existing `rand 0.8.6` (tungstenite's) — whose getrandom 0.2 has no
  enabled `wasm32-unknown-unknown` backend. Result: `cargo build -p sparq-wasm
  --target wasm32-unknown-unknown` fails to compile `getrandom 0.2`
  (`sparq-wasm` only configures getrandom **0.3**'s `wasm_js` backend), and
  `scripts/ci-bench.sh` skips its wasm-size step *silently* on build failure,
  so nothing gated it. Narrowing to `rand = "0.9"` keeps the vendored
  dependency graph byte-identical to the published crate's and makes the
  resolution sticky against future `cargo update`s.
- **Verified**: `cargo build --release -p sparq-wasm --target
  wasm32-unknown-unknown` compiles; bundle 1,554,093 B on `main` (merge
  `9917404`) vs 1,552,190 B on the pre-final-eleven `main` (`0fefc9a`) —
  the six parser patches cost ≈1.9 KB (+0.12%, a few bytes of build-path
  noise aside), all parser code that conformance requires.
- **Upstream**: nothing to propose — this is an artifact of path-patching, not
  an upstream bug. (At most, oxigraph could drop the rand 0.8 compatibility
  range, but it is harmless when consumed from crates.io.)

## 8. Cap the parser recursion depth (DoS hardening) [OPUS-4.8]

- **Why (security, not spec)**: `spargebra` is a `peg` recursive-descent parser,
  so each level of syntactic nesting — group graph patterns (`{ … }`,
  OPTIONAL/GRAPH/MINUS/UNION/LATERAL/SERVICE bodies, sub-SELECT WHERE,
  EXISTS/NOT EXISTS), bracketed/unary expressions (`( … )`, `!!…`), parenthesised
  property paths, RDF collections (`( … )`), blank-node property lists (`[ … ]`),
  and RDF 1.2 reified triples / triple terms (`<< … >>`, `<<( … )>>`) and
  annotation blocks (`{| … |}`) — maps onto
  one or more *native call-stack frames*. Upstream applies no recursion-depth,
  input-length, or stack-growth bound, so an attacker-controlled query string of
  a few thousand nested delimiters recurses until the call stack **overflows and
  ABORTS the process** (SIGABRT/SIGSEGV). This is reachable from sparq's
  unauthenticated `/sparql` endpoint via
  `PreparedQuery::parse → SparqlParser::parse_query` — a denial of service
  (sparq threat-model boundary **B2 / T-PARSE-DoS**, bead **sq-v5dg**).
- **Measured** (against this exact grammar, on a 2 MiB stack — the default for
  the tokio worker / blocking-pool threads on which the server parses, *not* the
  larger main-thread `ulimit -s`): the unmodified parser overflows at roughly
  **~180 nested levels in a debug build** and **~900 in a release build** (group
  nesting and bracketed-expression nesting behave alike). The shell `ulimit -s`
  (often 8 MiB) is irrelevant to the server's actual parse threads.
- **Fix**: thread a single shared nesting counter through `ParserState`
  (`recursion_depth`, cap `MAX_RECURSION_DEPTH = 128`). An empty-matching PEG
  guard rule `RecursionGuard() = {? state.enter_recursion() }` is placed in each
  recursive production *immediately after it commits to its opening delimiter*; it
  increments the counter and fails the parse with a clean syntax error once the
  cap is reached. What follows the guard, up to the closing delimiter, is
  optional in the grammar, and `state.leave_recursion(content)` gives the level
  back before it fails the rule if there was no content. So the counter is exact
  after a failed alternative too, and constructs side by side never add up. Every
  cycle of the rule graph passes through a guard; a new recursive rule needs one.
  Because PEG only surfaces the failure at the *furthest*
  input position (which masks the depth-guard failure for a uniformly nested
  input), `parse_query`/`parse_update` additionally check a `hit_recursion_limit`
  flag and, when set on a failed parse, return a dedicated
  `SparqlSyntaxErrorKind::TooDeeplyNested` error ("The SPARQL query is too deeply
  nested …") in preference to the raw "unexpected token" message. The cap chosen
  (128) sits with comfortable headroom (~30%) below the debug-build 2 MiB
  overflow point and ~8× above the deepest query in the W3C SPARQL 1.0/1.1/1.2
  conformance suites, so it overflows nothing yet rejects no legitimate query.
- **Tests**: `vendor/spargebra/tests/recursion_depth.rs` — a pathologically
  nested query for *each* recursion axis (groups, bracketed expressions, `!!`
  chains, property paths, collections, blank-node lists, triple terms, and the
  UPDATE template path; annotation blocks are in `tests/size_limits.rs`) is run on a 2 MiB thread and must return a clean `Err`
  (reaching `join()` at all proves no overflow); positive controls assert that
  64-deep nesting and a spread of ordinary queries still parse, and a boundary
  test pins that crossing the cap flips OK→Err in a sane range.
- **Verified**: `cargo test -p spargebra` (incl. doctests) and the full W3C
  SPARQL conformance suite stay green (Overall ≥ 1229 pass+divergence — see the
  report). `cargo clippy --all-targets` is clean.
- **Upstream**: proposed to oxigraph/oxigraph (the recursion cap is generally
  useful, not sparq-specific). See the PR description prepared with this change.

> Manifest note: the upstream manifest sets `autotests = false` (the published
> crate ships no `tests/` dir), so this patch also adds an explicit `[[test]]`
> target entry for `tests/recursion_depth.rs`. Like the `[workspace]` table and
> the `rand` pin (§7), that is a vendoring artifact, not an upstream change.

## 9. Custom-aggregate `DISTINCT` is unreachable in `iriOrFunction` [OPUS-4.8]

- **Spec / intent**: SPARQL 1.1 §11.6 makes custom aggregates an extension point
  (`Aggregate ::= … | FunctionCall`). spargebra goes a step further and already
  has an `Aggregate` grammar alternative for `<agg>(DISTINCT expr)` over a
  *registered* custom-aggregate IRI (`parser.rs`, the `name:iri() "(" DISTINCT
  Expression ")"` arm) — so the DISTINCT modifier on a custom aggregate is an
  intended, supported form. It just never parsed.
- **Bug**: in `PrimaryExpression`, `iriOrFunction()` is tried *before*
  `BuiltInCall()` (which owns `Aggregate()`). `iriOrFunction = iri() ArgList()?`
  has an OPTIONAL argument list. For `<agg>(DISTINCT ?x)` the regular `ArgList`
  cannot parse `(DISTINCT ?x)` (DISTINCT is not an `Expression`), so `ArgList()?`
  matches `None` and the rule greedily succeeds treating the bare IRI as a
  standalone term. Because `iriOrFunction` already succeeded, PEG never
  backtracks into the `Aggregate` rule, and the parse then fails downstream at
  the unexpected `(` with a misleading `expected ENCODE_FOR_URI`. The
  DISTINCT-free form (`<agg>(?x)`) was unaffected: there the regular `ArgList`
  *does* parse, `iriOrFunction` errors ("…is an aggregate function and not a
  regular function"), and PEG backtracks into `Aggregate` as designed.
- **Fix**: `iriOrFunction` rejects an IRI that is a *registered custom aggregate*,
  with or without arguments, with the error "…is an aggregate function and not a
  regular function". The name is checked before the arguments are read, so that
  nested calls are not read twice at each level (§17). That failure makes PEG backtrack into `BuiltInCall → Aggregate`,
  whose custom-IRI arms then parse both `(DISTINCT expr)` and `(expr)`. A bare
  aggregate IRI used as a standalone term is not valid SPARQL, so the rejection
  removes nothing legitimate; non-aggregate IRIs are untouched.
- **Tests**: `vendor/spargebra/tests/custom_aggregate_distinct.rs` — the
  prefixed-name and full-IRI DISTINCT forms must parse, the DISTINCT-free form
  must still parse, the `DISTINCT` flag must survive into the algebra
  (`Display`), and DISTINCT in a call to an *undeclared* (regular) IRI must
  remain an error. Engine-level WITH/WITHOUT-DISTINCT evaluation coverage lives
  in `crates/sparq-engine/src/aggregate.rs` (bead sq-fldo).
- **Upstream**: candidate for oxigraph/oxigraph — the `Aggregate` rule's intent
  is plainly to support `<agg>(DISTINCT …)`, which the rule-ordering defeats.

> Manifest note: as in §8, `autotests = false` means the new
> `tests/custom_aggregate_distinct.rs` target is declared explicitly in
> `Cargo.toml`. A vendoring artifact, not an upstream change.

## 10. Parse `MULTIPLICITY()` as a reserved-IRI extension builtin [OPUS-4.8]

- **Context (sq-v411r, survey §B2)**: the SPARQL 1.2 algebra uses `multiplicity(μ|Ω)`
  — replacing the informal `card[Ω](μ)` — as the multiset-cardinality device inside
  the Set-Function definitions and §18.4 BGP matching. It is a *definition* device:
  the W3C SPARQL 1.2 Query rec (and its editor's draft) define **no callable
  `multiplicity()` builtin** and ship **no `multiplicity` conformance test**. sparq
  exposes the device as an opt-in vendor extension so a query can write the
  multiset-weighted aggregate `SUM(?x * MULTIPLICITY())` the survey calls for.
- **Why a reserved IRI, not a new `Function` enum variant**: the shared `Function`
  enum is matched **exhaustively (no `_` wildcard)** by downstream crates we do not
  control — `sparopt`/`spareval` (pulled in via `oxigraph` for `sparq-bench`).
  Adding a variant breaks their compile under `--workspace --all-features`. So the
  parser maps the keyword `MULTIPLICITY` to `Function::Custom(<urn:sparq:fn:multiplicity>)`
  (a zero-arg call); the enum is byte-identical and every downstream matcher hits its
  existing `Function::Custom(_)` arm. The sparq engine recognises the reserved IRI in
  aggregate evaluation + function dispatch.
- **Fix**: one `BuiltInCall` alternative — `i("MULTIPLICITY") _ NIL()` (the zero-arg
  shape of `NOW()`/`RAND()`), gated behind `sparql-12`, emitting the reserved-IRI
  `Function::Custom`. No `Function`/`Display` change.
- **Tests**: engine-level evaluation + the parse round-trip live in
  `crates/sparq-engine/src/exec.rs` (`mod multiplicity_builtin`) and
  `crates/sparq-engine/src/aggregate.rs`. Semantics: folding the **distinct** group
  solutions weighted by each one's bag cardinality, so `SUM(?x * MULTIPLICITY())`
  equals plain `SUM(?x)` over the bag.
- **Not upstream**: this is a sparq extension, not a spec conformance fix — it is NOT
  prepared as an oxigraph PR (unlike §1–§6). Drop if/when W3C standardises a callable
  multiplicity builtin.

## 11. Deterministic internal variables for the bounded zkvm evaluator

<!-- zkp-10.1; sparq-local portability patch. -->

On `target_os = "zkvm"` only, generated aggregate/projection variables use a
checked monotonic counter in the `#sparq-zkvm-var#` namespace. The `#` character
is outside SPARQL VARNAME syntax, so user variables cannot capture these internal
names. Namespace exhaustion panics and cannot produce a successful guest receipt.
Other targets keep the upstream allocator unchanged.

This removes the parser's ambient-randomness requirement when running inside the
detached exact-evaluator guest; it does not implement RAND, UUID or RDF blank-node
generation. The actual guest proof fixture in `zk/sparql-evaluator/host/tests`
exercises aggregate aliases and a grouped subquery with this allocator.
Retiring the vendored tree must preserve equivalent guest portability.

The opt-in `sparq-deterministic-paths` feature also lowers fixed-length path
intermediates into checked monotonic `#sparq-path#` blank-node patterns, on native
and guest targets. These are existential query variables, excluded from
`SELECT *`; they are not generated RDF data. The leading `#` cannot be written
in a source blank-node label, allowing the exact evaluator to distinguish
internal patterns from source blank nodes. The parser reserves a legal label
prefix absent from the source. SPARQL serialization uses the reserved label
without the internal marker, including for CONSTRUCT and UPDATE. Normal parser
builds keep the upstream allocator. The detached evaluator enables this feature
explicitly.

The opt-in `sparq-deterministic-blank-nodes` feature (enabled by sparq-engine's
`deterministic-blank-nodes`) replaces random labels for anonymous nodes (`[]`,
collection cells, reifiers, template nodes) with a monotonic counter behind a
per-parse prefix, `sparqanon` extended with `x` until it occurs nowhere in the
(unescaped) parser input. No written label can then begin with it, and the labels
stay valid `BLANK_NODE_LABEL`s, so algebra serialized back to SPARQL reparses.

## 12. Preserve query VERSION metadata without changing the algebra enum

`SparqlParser::parse_query_with_versions` returns the existing query
algebra together with every version label in source order. The legacy `parse_query`
method keeps its return type and discards this metadata explicitly. Repeated
announcements remain valid syntax (including the pinned W3C `version-06` case);
supported-label and semantic-option checks belong to the consuming engine. UPDATE behavior is unchanged.
The engine's `ebv_dialects` tests cover label retention, declarations in comments
and literals, explicit conflicts, nested evaluation and metadata-preserving
integration paths. This is local API plumbing for scoped EBV rules, not a full
SPARQL 1.2 implementation or an upstream audit claim.

## 13. Ordered parser collections on the zkVM target

On `target_os = "zkvm"`, private parser maps use `BTreeMap`. Parser sets use
a fixed-key hasher because oxrdf blank nodes do not implement `Ord`.
This avoids host-seeded hash initialization during guest parsing.
Native builds retain the upstream collection types and public parser signatures.

## 14. Left-associative arithmetic

The parser folds each chain of additive or multiplicative operators from
the left. Parentheses override grouping. Thus `5 - 2 - 1` means `(5 - 2) - 1`
and `8 / 2 * 2` means `(8 / 2) * 2`. This implements
[SPARQL rules 116 and 117](https://www.w3.org/TR/sparql11-query/#rAdditiveExpression)
with [XPath associativity](https://www.w3.org/TR/2010/REC-xpath20-20101214/#id-precedence-order).
The [upstream parser](https://github.com/oxigraph/oxigraph/blob/main/lib/spargebra/src/parser.rs)
uses left-associative infix rules. The vendored grammar uses PEG repetitions
and a fold for each precedence level.

## 15. Signed numeric tokens

At the start of an operand the parser matches an adjacent signed integer,
decimal or double before trying a unary operator. This preserves the lexical
sign in `STR(+1)`. Whitespace and comments can follow a unary or binary
operator but cannot split a numeric token. The additive loop still consumes
infix signs under [SPARQL grammar notes 3 and 6](https://www.w3.org/TR/sparql11-query/#grammar).

## 16. Positive numeric objects after property paths

The parser leaves `+` for the object when it immediately precedes a digit or
a decimal point followed by a digit. Thus `<urn:p> +1`, `<urn:p> +1.00`,
`<urn:p> +.5` and `<urn:p> +1e0` all keep the sign in the RDF literal.
The same rule applies to each predicate in a property list and to the last
element of a sequence or alternative. After a comma the parser already
expects an object.

Under [SPARQL 1.1 grammar notes 3 and 6](https://www.w3.org/TR/sparql11-query/#grammar),
`<urn:p>+ 1`, `<urn:p>+ ?o` and `<urn:p>+ <urn:o>` are one-or-more paths.
A comment and newline between the plus and the number also leave a path
modifier. Neither `?` nor `*` starts a number. The existing variable check
recognizes `?1` as a variable, while `? 1` and `*1` use path modifiers.

## 17. Bound what a small request expands to (DoS hardening)

§8 bounds nested brackets. A short request can still ask for a deep tree without
any, or for far more text or work than it holds. The parser now returns an
ordinary syntax error for each of these.

- **Tree depth.** A flat `1+1+1+…`, a run of `OPTIONAL`s or a long path is a tree
  as deep as it is long, and everything that walks or drops it recurses. A parsed
  pattern, expression or path has at most `MAX_TREE_DEPTH` levels (half as many on
  wasm32), reported as `TooDeeplyNested`. A chain of an associative operator (`||`,
  `&&`, `UNION`, `|`, several `FILTER` or `HAVING` conditions) longer than
  `LONGEST_LEFT_CHAIN` becomes a balanced tree, so its length is not limited.
  Shorter chains keep the upstream shape. Each computed column of a SELECT and each
  computed key of a GROUP BY is a level too, so a query has fewer than 512 of them.
- **Joins.** The elements of a group that are joined (groups, `UNION`, `GRAPH`,
  `VALUES`, sub-`SELECT`) are such a chain too, but keep the upstream shape as long as
  its depth is within `LONGEST_LEFT_JOIN`, half of `MAX_TREE_DEPTH`. Only the elements between two operators are
  regrouped: `OPTIONAL`, `MINUS`, `BIND` and `LATERAL` depend on all that is to their
  left, and each still adds a level. So does each join in a run with a `SERVICE`,
  which is evaluated with the bindings of what is to its left.
- **Text.** A long prefix, base IRI, subject, predicate, `WITH` or `GRAPH` name is
  written once and copied at every use, and each level of nested `SELECT *` lists the
  variables in scope again. The copies may add `EXPANSION_PER_BYTE`
  bytes per byte of the request plus `EXPANSION_FLOOR`, reported as `ExpandsTooFar`.
  A relative IRI counts at least the length of the base, which resolution reads, and is
  kept without the room that resolution reserves for the base.
  So a request of nearly a megabyte that repeats a long subject, predicate and graph
  name over a hundred thousand very short relative IRIs can be refused, although its
  copies alone would fit.
- **Alternatives.** A PEG alternative that fails after a nested construct makes the
  next one read it again, so the time could double at every level. The rules are
  written to read each construct once, also when the request is invalid: what differs
  is an optional tail (`; SEPARATOR` in `GROUP_CONCAT`, the suffix of a literal), or
  is decided before the content (whether a function is a custom aggregate, whether a
  `{|` follows a reifier, whether `DISTINCT` or `SILENT` is there). Those two keywords
  are not read from the start of a prefixed name: `SERVICE silent:x {}` calls
  `silent:x`, where upstream reads `SERVICE SILENT :x {}` if `:` is declared. With an
  undeclared prefix, as in `COUNT(DISTINCT:x)`, the request is refused. Updates such as
  `LOAD silent:x` follow the same rule. Two budgets catch what is left: entries into nested
  delimiters, over all the alternatives tried (`NESTED_PER_BYTE` and `NESTED_FLOOR`),
  and bytes read again after going back (`REREAD_PER_BYTE` and `REREAD_FLOOR`,
  counted between tokens). Both are reported as `ExpandsTooFar`.
- **Lists.** The checks for repeated or undefined variables and the search for an equal
  aggregate use sorting or hash sets, since a list may be as long as the request.
  Results keep the order of the text.

§8 says that its cap keeps debug builds within a 2 MiB stack. That does not hold for
nested function calls and nested `EXISTS`, which take far more stack per level in a debug build. The
tests here run those on a thread with a larger stack. Release builds are within it.

`tests/size_limits.rs` covers each limit, the shapes on both sides of it, nested
constructs and long lists that must be read in time, and ordinary long requests that
must still parse.

## 18. A prologue before each update operation

`Update ::= Prologue ( Update1 ( ';' Update )? )?` ([SPARQL 1.1, rule 29](https://www.w3.org/TR/sparql11-query/#rUpdate))
is recursive, so `PREFIX` and `BASE` may come before every operation and after
the last `;`. Upstream reads one prologue, at the start of the request. A later
declaration adds to the earlier ones or replaces them. Each operation consumes
its own optional separator and the declarations that follow it, so a trailing
relative `BASE` resolves once. A separator requires a preceding operation.
A later `VERSION` (SPARQL 1.2) is still a syntax error because the engine
checks version labels only in the initial prologue. See `tests/update_prologue.rs`.

## 19. The insert behind `ADD`, `COPY` and `MOVE` can be recognised

The parser rewrites these operations as SPARQL 1.1 Update defines, to `DROP` and an insert
that reads the source graph. Upstream names the variables of that insert `s`, `p` and `o`, so
nothing tells it from `INSERT { GRAPH <b> { ?s ?p ?o } } WHERE { ?s ?p ?o }`. Here they have
reserved names, and `GraphUpdateOperation::is_graph_copy` reports it. `sparq-server` refuses such
an operation when the request names a dataset for its `WHERE` clauses. A request that uses the
reserved names itself is refused in that case too. `tests/update_prologue.rs` covers it.

## 20. Resolve relative IRI references consistently

The fork exports `spargebra::resolve_iri_reference` starting with version
`0.4.7`. The IRIREF rule uses it for parsed terms and relative BASE and
PREFIX declarations in queries and updates. Query evaluation uses the
same function for string operands of IRI and URI, including in updates (patch 23).
It removes dot segments after merging relative paths, including when
the reference supplies an authority or the base directory contains dot
segments. Absolute RDF terms retain their spelling. If the merged path
starts with `//` without an authority, resolution fails. Serializing such
a path would introduce an authority. See
[RFC 3986 section 5.2](https://www.rfc-editor.org/rfc/rfc3986#section-5.2)
and the regression tests in `crates/sparq-engine/tests/query_base_scope.rs`.

## 21. Bind variable aliases in GROUP BY

Starting with `0.4.8`, the parser uses a bare variable directly only
when it has no alias. For `GROUP BY (?x AS ?k)` it extends the input
with `?k` bound to `?x`, then groups on `?k`. HAVING and projection
can both use the key. The regression in
`crates/sparq-engine/tests/aggregate_identity.rs` compares both forms
against explicit typed answers.

An alias must introduce a fresh variable, as for BIND. Given
`VALUES (?x ?y) {(1 1)(2 1)}`, both `GROUP BY (?x AS ?y)` and
`GROUP BY (?x AS ?k) (?y AS ?k)` are parse errors. This applies to
expression aliases and unbound columns too. Use `GROUP BY ?x` to group
on an existing variable. The same regression checks that an earlier key
can be read and a variable hidden by a subquery can be reused.

Check the keys in source order. A leading bare key reserves its name,
so `GROUP BY ?k (?x AS ?k)` fails. The reverse order
`GROUP BY (?x AS ?k) ?k` introduces a fresh alias and reads it again.
It groups like `BIND(?x AS ?k)` followed by `GROUP BY ?k ?k`.

## 22. Separate the ADJUST algebra from its grammar

The optional `sep-0002-algebra` feature exposes `Function::Adjust` and
its formatting for exhaustive visitors. Only `sep-0002` enables ADJUST
syntax. It includes the algebra feature. A production build alongside
the exact planner therefore keeps the default parser grammar.

## 23. Preserve update bases and empty templates

`Update::base_of(index)` gives the base for evaluating an operation, including
each part of an expanded `ADD`, `COPY` or `MOVE`. The parser leaves
`operation_bases` empty when every operation uses the final `base_iri`.
Otherwise the vector follows `operations` in order, including entries without a base.

The printer emits base changes, including a trailing declaration. Parsing an
absolute IRI under a base preserves its dot segments. Relative references still
resolve against the current base. The printer writes the `WHERE` pattern directly
to avoid adding a projection, and emits `INSERT { }` when both templates are empty.
See `tests/update_prologue.rs`.

## 24. Blank node labels in basic graph patterns

[SPARQL 1.2 §19.6](https://www.w3.org/TR/sparql12-query/#grammarBNodes)
limits a label to one basic graph pattern. `BIND`, `VALUES` and nested
groups end the surrounding pattern. `FILTER` keeps it, including across
`EXISTS` and `NOT EXISTS`, whose bodies have their own patterns.

The parser records the starting offset of the first pattern to use each
label. A nested group saves and restores just the current offset. No group
boundary scans or copies earlier labels. UPDATE retains that map across
`WHERE` clauses. Template labels are separate and `INSERT DATA` keeps its
own request-wide check. The query and update cases are in
`parser::blank_node_scope_tests`.

## 25. Incomplete codepoint escapes

With the feature `standard-unicode-escaping`, which nothing in the workspace enables, an
incomplete `\u` or `\U` could make the parser panic or skip the escape after it. An
incomplete escape now stays in the text as it is, and the grammar judges it.
`tests/size_limits.rs` has the cases.

## 26. Print one level of solution modifiers at a time

`src/algebra.rs` reverses `build_select` once per query level. Repeated
modifiers start a subquery. A narrower projection under ASK or CONSTRUCT
keeps its LIMIT with its ORDER BY. SPARQL has no syntax for an empty
projection over a pattern with variables, so it prints as `*`.

Each SELECT restores its own aggregate calls, grouping, HAVING and VALUES.
The printer preserves expression precedence, group scope and §17's tree
shapes. It caches subtree facts for one rendering to avoid repeated walks.
A FILTER between two triples blocks keeps a shared blank node label in one
basic graph pattern. If a group has fewer FILTERs than block boundaries, they
go where a label is shared. An aggregate call in WHERE, which SPARQL does not
allow but the parser accepts, can still pull a FILTER away from its boundary.

In `src/update.rs`, `WITH <g>` denotes one default graph with `named: None`,
and `USING <g>` denotes one with `named: Some([])`. In `src/term.rs`, when
Unicode preprocessing would read a literal backslash followed by `u` or
`U` as a codepoint escape, the printer spells the letter as `\u0075` or
`\u0055`.

`tests/roundtrip.rs` compares reparsed algebra. The workspace also checks
seeded inputs, the W3C suites and a `PodStore` rewrite. Fresh aggregate
names are compared by binding position and use.

## 27. One table for the built-in functions

`src/built_in.rs` lists the functions with ordinary arguments: name, least and
most arguments, and what the call becomes. One grammar rule reads the name, looks it
up and reads the arguments. Upstream has an alternative for each function. The
parser tried them one after another, and each compiled its own copy of the argument
list, which made the rule the largest function in the browser build. A new function
is one line in the table.

White space and comments may stand between `CONCAT`, `COALESCE` or `BNODE` and the
bracket, as the SPARQL grammar allows between any two tokens. `tests/built_in.rs`
checks every name with every number of arguments.

## 28. A dot between two triples of an update

`src/parser.rs`, rule `Quads`. Two triples outside of a `GRAPH` block could follow each other
without a dot, so `INSERT DATA { :a :b :c :d :e :f }` was read as two triples, and a reifier with
a property list, `:a :b :c ~ [ :d :e ]`, as a reifier and a new statement. The rule now has the
shape of the SPARQL grammar, `TriplesTemplate? (QuadsNotTriples '.'? TriplesTemplate?)*`.
`tests/update_triples.rs` has the cases.

## 29. Groups in every form of a query, and nowhere else

`src/parser.rs`, function `build_select`. The SPARQL grammar gives `ASK`, `CONSTRUCT` and
`DESCRIBE` the same solution modifiers as `SELECT`, but upstream treats these forms as `SELECT *`
and so refused their `GROUP BY` and every aggregate in their `HAVING` and `ORDER BY`. They now have
a level of aggregates of their own and project the group keys. `SELECT *` with groups stays an error.

An aggregate in `FILTER`, `BIND` or `GROUP BY` is an error now (note 13 of the grammar). Upstream
accepted it in a query with `SELECT`: the variable that replaced the aggregate was never bound
there, so `FILTER(COUNT(*) > 1)` silently removed every solution. The message points to `HAVING`.
The printer in `src/algebra.rs` therefore no longer looks for aggregates inside a pattern, and it
prints the groups of `ASK`, `CONSTRUCT` and `DESCRIBE *` in place instead of as a subquery.

`SELECT ?x ?x` is accepted and has one column: the specification collects the selected variables in
a set (section "SELECT Expressions"). `SELECT ?x (1 AS ?x)` stays an error, as that section says.

`tests/grouping.rs` has the cases, and `crates/sparq-engine/tests/groups_in_every_form.rs` the
answers.

## 30. All names of the grammar

`src/parser.rs`, rules `PN_LOCAL` and `PN_CHARS_BASE`. Upstream reads the part after the prefix up
to the second group of dots, so `dbr:J._R._R._Tolkien` and `ex:v1.0.2` were errors. It also leaves
out the letters from U+10000 to U+EFFFF, in every kind of name. `tests/names.rs` tries every short
text against the grammar, for prefixed names, prefixes, blank node labels and variables.

## 31. A fast reader for the data of an update

`src/data.rs`, feature `fast-data`, and the rules `SimpleQuadData` and `SimpleGroundQuadData` in
`src/parser.rs`. The grammar tries several forms for each term of `INSERT DATA { … }`. The reader goes
over the bytes once. It knows IRIs, prefixed names, labelled blank nodes, literals, `;`, `,`, comments
and `GRAPH`. For everything else, such as `[ … ]`, lists, triple terms, variables and every error, it
gives up, and the grammar reads the block from its start. So all error messages come from the grammar.

The reader counts what prefixes and `;` or `,` add to the text exactly as the grammar does (§17). When
it gives up, the count goes back to what it was before the block.

The tests in `src/data.rs` read random updates, and every kind of term in every place, in both ways,
and compare the results. `SPARQ_RANDOM_UPDATES` and `SPARQ_RANDOM_SEED` choose more and other updates.
They need the feature: `cargo test --features sparql-12,sep-0006,fast-data`.
