# General exact queries

The [v16 upgrade](../SKILL.md#exact-bounded-answers) applies to every schema, including closed
IRI projections. Mixed profiles fail before wallet selection. The upgrade itself
preserves [signed credential encodings](../../merkle-credentials/SKILL.md#signed-tables).
Use fresh issuance for [name views](exact-order.md#signed-name-views)
with `columns::TEXT_SCHEMA` or [relative IRIs](exact-order.md#relative-iris)
with `columns::REFERENCE_SCHEMA` (`IRIPATH2`). Reissue provisional `IRIPATH1`
credentials and regenerate their setup and pins. Read `Width::encoding` before
using numeric bounds for [terminal products](exact-order.md#terminal-products) or signed views.
For Groth16, `Setup::generate()` selects the age and issuer template.
Use `Setup::generate_for(&request)?` for general queries and set the maximum credential count, check flags and `max_results` before setup. The public template query travels in the artifact. Use public example constants.
The circuit reserves `min(live_bound, max_results)` released rows up to 256 and proves the full cardinality. Keep `Error::TooManyRows` local. It precedes consent, and the scheduled service reports only a refusal.
When `ResourceReport::public_tail` is true, the verifier reconstructs the core bag from the presented columns and replays [eligible final expressions and order](exact-order.md#final-projections) under the native evaluation budget. Both endpoints derive the split from the request.
The holder recompiles this query and compares the actual request's algebra, page selection, variable wiring and bounds with the validated template. A new challenge, policy values or different scalar constants can reuse a key if the shape matches. Never select a plan from wallet contents.
Use [`HolderCache::with_limits(n, bytes)`](exact-prover.md#holder-memory) for a count and byte budget. The defaults are eight artifacts and one GiB of tables.
`ReleaseSlot::receive_with_cache` fetches the full artifact. A new key can reuse a local matrix across verifier pins when the public synthesis inputs match. A tight deadline can reveal prior use. Budget for cold validation and keep a separate cache per trust context. `receive` disables approval retention. Only the default shape uses the process-wide base matrix. Either path initializes it on first use.
`evict(pin)` removes all matching entries and leaves existing handles valid.
After admission, matching the last query text, result limit, full template inputs and digest reuses only the matrix comparison. This includes a fresh challenge on a query different from the artifact.
On a miss, budget for rehashing the approved matrices if the synthesis inputs match the artifact or compiling the incoming program afresh otherwise. The digest check precedes wallet selection.
The holder checks every constraint before producing the proof.

For a single licence with a linked birth date, call
`request.subject_age("2009-05-23", validity_ms, accepted_digests)?`.
Pin authorised issuers and provide current snapshots and the holder key.
The issuer signs the date only when the root has one subject and that
subject has exactly one birth date. A missing or ambiguous association
fails the check. An older person elsewhere can satisfy the general
age ASK. Holder key possession alone cannot identify the driver.

For example, try these queries with the draft carrier.

```sparql
PREFIX : <urn:payments:>
ASK { ?s :account ?a . ?s :amount ?v . FILTER NOT EXISTS { ?s :returned true } }
```

```sparql
PREFIX : <urn:payments:>
SELECT ?g (COUNT(*) AS ?n) { ?s :category ?g } GROUP BY ?g HAVING (COUNT(*) > 1)
```

`Evidence::select` and `service::Acceptance::select` contain `Some(Select { variables, rows })`
for SELECT, including the empty bag. The Boolean `answer` indicates nonemptiness.
Each cell is an optional RDF term. `Select::json()` omits unbound variables. To reproduce the presentation's `result`, use `let mut value = select.json(); value.sort_all_objects(); let bytes = serde_json::to_vec(&value)?;` and preserve array order. Starting with `graph.json()` gives the presentation's `resultGraph`. The CONSTRUCT statement hashes canonical N-Quads. See [exact result bytes in Python and JavaScript](exact-order.md#exact-result-bytes) for numeric variable names and UTF-8.
Use `Plan::bounded(query, slots, max_results)` before setup to check the public
query and capacity. `Plan::lower` previews one slot and up to 64 results.
`Plan::with_schema` takes a fourth argument, the signed schema. Set the
same `Issuer::schema` on each issuer. Use `columns::SCHEMA` for compact
credentials or `columns::WIDE_SCHEMA` for wide hidden credentials with
direct issuer keys. Two other wide profiles are available
with `columns::NUMERIC_SCHEMA` and `columns::INDEXED_SCHEMA`. The former
bounds payment fanout and authenticates full-length IRI order keys
for direct default-graph subject scans on the four numeric-profile
pages. The latter bounds fixed subject and residual predicate lookups.
Check the [issuance restrictions](../../merkle-credentials/SKILL.md#signed-tables)
before choosing either. `Plan::explain(query, slots, max_results, schema)`
reports physical and live rows, expression widths, result rows, answer bytes
and the first failure. `Request::explain()` includes the full envelope in
`encoded_bytes` and the serialized holder artifact in `setup_bytes`.
A zero `setup_bytes` means sizing has not run, as in a plan preview or an
early failure, or that the request is post-quantum and has no setup. Set `max_bytes` for the presentation. Admission charges 160 bytes
per key bit in `comparison_bits`, including repeated orders, cuts and aggregate comparisons. This
early budget and the separate serialized setup cap each allow 128 MiB.
A registered key supplies the fixed size. Add the current query's source
bytes. The holder applies the local matrix checks or reuses the validated comparison as described above.
Budget for temporary memory beyond the serialized cap. For dynamic templates,
owner registration and the first holder approval synthesize the full symbolic circuit
under the plan limits even for a small key. A rotated key can reuse a resident
local matrix in the same holder cache when all public synthesis inputs match,
including the query source and parameters. Every new artifact undergoes full
validation. When building a new matrix, both paths check dimensions before
expanding symbolic rows. Only synthetic tests enable instance outlining.
Production synthesis rejects it with `Error::Plan`.
The fixed age template builds its matrix once per process on first use,
before the dimension check. The A query length must equal the variable count
and the H query length plus one must equal the evaluation domain size.
Matching dimensions still require full validation against local matrices.
Ordered rows use query keys followed by the [tie rules](exact-order.md#ordering-and-aggregates), including hidden scan keys where needed.
Unordered bags use RDF spelling and result-local blank labels.
The circuit checks multiplicity and, when ordered, the mapping to sorted positions.
Use `Answer::Select` with N-Triples cells in the comparison adapter.

For example, request the two largest distinct payments.

```sparql
PREFIX : <urn:payments:>
SELECT DISTINCT ?v { ?s :amount ?v } ORDER BY DESC(?v) LIMIT 2
```

For CONSTRUCT, read `Evidence::graph` or `service::Acceptance::graph`.
The carrier uses `resultGraph` with a single `@graph` array. Use `Construct::json()`
for this object, `len()` for triple count and `nquads()` for canonical RDFC
Appendix A output. `Construct::from_nquads` requires that exact default graph
encoding. Only the exact adapter accepts `Answer::Construct { nquads }` with
its `rdfc-v2` codec. Template blanks are fresh per solution. Invalid or unbound
triples drop out before deduplication. An empty graph uses an empty array,
the empty N-Quads string and a false nonemptiness bit. The empty `@graph`
array extends the current presentation draft.

## Data conditions

Use the query, maximum credentials, result limit and issuer schema from the request. Plan the query before choosing a setup. The post-quantum method `exact-whir` uses the same names and rules. Its circuits are smaller, so it needs `few-rows` for fewer queries. `Plan::with_schema` measures a Groth16 setup, so read the list of a post-quantum request from `Request::explain().conditions` or `Error::NeededConditions`. The following verifier code assumes a single schema shared by all issuers.

```rust
let plan = sparq_zk_exact::Plan::with_schema(
    &request.query, request.max_credentials, request.max_results, schema,
)?;
let needed = plan.conditions();
let names: Vec<_> = needed.iter().map(|c| c.as_str()).collect();
println!("Required data conditions {names:?}");
request.checks.conditions = needed.to_vec();
let setup = sparq_zk_exact::Setup::generate_for(&request)?;
```

The `conditions` field of `ResourceReport` exposes the same ordered list. With `Request::explain()`, inspect `first_failure` too. A missing, extra, repeated or misplaced condition gives `Error::NeededConditions(set)`. Use `set.to_vec()` to show the required list. `Condition::parse` recognizes the wire names below. `ConditionSet::new` is for diagnostics. Preserve the original request list when validating it.

| Condition | Checked property |
|---|---|
| `FewRows` (`few-rows`) | For each predicate that a pattern names and that has no signed table of its own, every credential of the proof has at most eight statements. |
| `NoBlankKey` (`no-blank-key`) | A potentially distinguishing sort key, cut candidate or MIN, MAX or SAMPLE choice is free of blank nodes. A hidden key still counts. |
| `ShortIri` (`short-iri`) | An IRI read by the private short-key comparison for ORDER BY, MIN or MAX fits 30 bytes. A full signed subject order and a verifier sort of released terms have separate rules. |
| `ShortText` (`short-text`) | Character comparisons, private ordering, extrema, text functions and GROUP_CONCAT use strings or tagged strings up to 12 UTF-8 bytes and exclude opaque literals. Compact intermediate results also have to fit. Equality and sameTerm can compare long identities. |
| `TotalRange` (`total-range`) | Each SUM or AVG total fits signed 64-bit range for all-`xsd:integer` inputs. Otherwise its absolute value scaled by `10^18` is strictly below `2^125`. Check the total after grouping and DISTINCT and before AVG division. |

`few-rows` is for queries that read a predicate such as `schema:birthDate` from the whole table of several credentials. The planner asks for it only if the query is refused without it, also with the other conditions, or if the setup would be too large. It counts the statements of every credential in the proof, even if the query makes no use of them, for example in an OPTIONAL. `ResourceReport::steps` has a `compaction` for each predicate. The formats with 256 rows take up to three credentials this way:

```sparql
PREFIX schema: <https://schema.org/>
SELECT ?d { ?s schema:birthDate ?d }
```

The hashes of four such tables alone exceed the setup limit. The post-quantum method hashes them with fewer constraints and takes up to four credentials. Issue with `INDEXED_SCHEMA` (`INDEXED3`) to answer such queries over one to four credentials without a condition. A preview from `Plan::with_schema` measures the setup without the checks of a request, so read the list of a request with status, holder or pseudonym checks from `Error::NeededConditions`.

For the other conditions only evaluated operands of live rows count. A prior filter removes a row from later checks. IF and COALESCE skip unselected branches. A cut checks its input before discarding rows. Numeric cancellation is allowed even if an intermediate sum exceeds the final range. The native engine can promote a partial integer overflow to binary64 and produce a different rounded answer. For instance, the exact sum of `9223372036854775807`, `1` and `-9223372036854775807` is one regardless of input order.

The setup, request digest and statement bind the list. The JSON parameters of the request include `dataConditions` only for a nonempty list. The presentation doesn't repeat it. Inspect `VerifierKey::conditions()`, `Evidence::conditions` and the verified `Acceptance::conditions`. Use `Inputs::allow_conditions` for the exact carrier in addition to any separate linkability opt-in. On the comparison adapter, a nonempty list gives `Disclosure::ResultAndConditions` and the declaration's `dataConditions` parameter holds the JSON array as a string. The wallet opts in with `Wallet::allow_conditions`. Both flags default to false.

## Query profile

Use BGPs, GRAPH, joins, OPTIONAL, MINUS, correlated EXISTS and NOT EXISTS,
UNION, VALUES with UNDEF, subqueries, FILTER, BIND and projection.
Subqueries in EXISTS or NOT EXISTS must not reference outer variables, even
in unprojected expressions. Use fixed predicates for ordered comparisons,
and ORDER BY. Admission checks the whole plan.
Path sequences, alternatives and inverses preserve route multiplicity.
Negated property sets exclude directed predicates. With a fixed endpoint
the circuit follows all reachable edges up to a public capacity of 32.
For two variable endpoints the limit is eight edges and sixteen incident
vertices, plus the active graph domain for zero steps. Larger bounds
fail before selection. There is no path truncation. A repeated optional
or reflexive edge has reflexive transitive closure. Inside EXISTS or
NOT EXISTS, keep outer variables out of nullable path endpoints.

For data reads use GROUP BY, COUNT, SUM, AVG, SAMPLE, GROUP_CONCAT, DISTINCT and HAVING.
For MIN and MAX use a grouping key, canonical integer VALUES, publicly eligible boolean VALUES or a direct `NUMERIC4` quantity. Conditions can also cover direct scans of IRI subjects, `NUMERIC4` accounts and wide names.
ORDER BY accepts ASC or DESC expressions. Literal families sort as numbers, booleans, dateTimes, dates, short plain
strings and short tagged strings, in that order. Private IRI order keys
must fit thirty bytes unless the query uses one credential and its signed subject key applies. A wide SELECT on a direct scan can
order a complete single-column bag using released terms, including long IRIs and direct copies.
This also works for compact birth dates. A potentially distinguishing private blank key requires `no-blank-key`.
In comparisons and IN, a dateTime without a time zone denotes its UTC instant.
For example, `2000-01-01T00:00:00` and `2000-01-01T01:00:00+01:00` compare
equal as dateTimes. They remain different terms for sameTerm, joins, grouping
and DISTINCT. ORDER BY still puts the one without a zone first on an ascending tie.

Numbers, simple strings, language-tagged strings, booleans, dateTimes and
dates are separate classes. For bound, well-typed literals in different
classes, `=` returns false and `!=` returns true. Ordering operators such
as `<` raise an error across classes and on language-tagged strings, even
with the same language tag. For an unrecognized literal, including
a duration from TIMEZONE, equality succeeds for the identical term, returns
false against an IRI or blank node and raises an error against any other
literal. The table limits and data conditions still apply.

A direct VALUES column keeps input order for SAMPLE and GROUP_CONCAT. SAMPLE takes the first eligible term.
For `NUMERIC4` use the canonical compact build as the parity reference. Other index sets may visit tied terms in a different order.
Use [complete ranks for ordered answers](exact-order.md#ordering-and-aggregates). Direct copies retain scan order through transparent projections. On a complete release the verifier can order a visible quantity if the primary rank fixes every other projected value. Otherwise break quantity ties by signed object then subject if needed. DISTINCT retains the best complete rank even for hidden keys. Unresolved ties refuse before setup.
For an observable private cut at least one ORDER BY key must depend on a value that the query leaves free. The planner follows live operands through BIND, SELECT aliases and projections to the operator that binds them, including joins, UNION, OPTIONAL, groups, paths and GRAPH. Constants, a VALUES column with one value and variables pinned by a FILTER supply nothing. For example, `ORDER BY (1)` refuses and so does `FILTER(?x=5) ORDER BY ?x`.
The check reads the query and the schema, never the wallet or the request policy. It does not decide whether a filter can match, so an admitted page can be empty. Complete tie order still applies. With one credential, a direct subject order uses all signed words. Both `Setup::generate_for` and request admission check the signed table’s 256-byte issuer IRI limit. Recheck admission and setup loading when changing compiler revisions within v16.
Restrict SAMPLE to public choices, one possible occurrence or a fixed identity. An independent SELECT inside EXISTS starts a fresh scope and can sample public VALUES. A private mask that distinguishes individual members rules out that choice.
Omit repeated GROUP BY alias keys. Rebuild setup, pins and requests for affected aggregates, copies, ordered releases and windows.
See [ordering, aggregates and wide string projections](exact-order.md)
for the compact index configuration, aggregate rules and output limits.

Use [`ClosedSelectPreview::classify(text)`](exact-order.md#closed-select-preview) to distinguish `SelectClassification::{Reads, ReadFreeUnsupported, Admitted}`. The exact planner separately checks bounded VALUES tables and requires the default or VERSION 1.2 on every form. Use codepoint escapes only in strings and IRI references. The production parser reads the original bytes.
For [closed SELECTs on wide schemas](exact-order.md#closed-public-patterns), check `public_projection` for folding and
`Request::explain().ordinary_failure` for a failed attempt to retain the ordinary setup layout.
With `min_credentials = 0` a folded SELECT gives no evidence of credential possession.
The wildcard `.` follows [F&O 1.0](https://www.w3.org/TR/2010/REC-xpath-functions-20101214/#flags). It matches carriage return (CR) and excludes line feed (LF).
The following limits apply to private data.

- Use Boolean operators, IF, COALESCE, BOUND, sameTerm, IN, NOT IN, comparisons,
  isIRI or isURI, isBlank, isLiteral and isNumeric. Expression errors leave
  BIND targets unbound and fail FILTER. Scanned identities retain lexical forms.
- Integer and decimal inputs use a scale of ten to the eighteenth power with
  up to eighteen fractional digits. Signed inputs have scaled magnitude
  below `2^96` for compact and `2^123` for wide. Computed magnitudes
  must stay below `2^125`. Use unary signs, addition, subtraction,
  exact-scale multiplication, division, ABS, CEIL, FLOOR and ROUND.
  Division and AVG round ties away from zero. ROUND breaks ties upwards.
  Unary plus preserves numeric spelling. Cast bounded numbers and booleans
  with xsd:integer or xsd:boolean. Admission checks worst-case magnitudes
  and scales for products, divisors and totals without `total-range`. Division by zero
  produces an expression error, as does casting outside signed 64-bit range.
  Overflow in bounded integer addition, subtraction, multiplication, negation
  and ABS promotes to integral binary64. Larger integer spellings use scale-zero
  decimals. See [composition limits](exact-order.md#numeric-expressions).
  AVG with zero counted operands and empty SUM give integer zero.
  xsd:boolean accepts the full numeric payment range and tests for a nonzero value.
- Use YEAR, MONTH, DAY, HOURS, MINUTES, SECONDS, TZ and TIMEZONE on positive
  four-digit-year xsd:dateTime values with up to three fractional digits,
  Z, an offset up to fourteen hours or no zone. TIMEZONE on a local value yields an expression error.
- Short strings and normalized tags each fit twelve UTF-8 bytes. Use STRLEN
  and integer-index SUBSTR on code points, STRSTARTS, STRENDS, CONTAINS,
  STRBEFORE, STRAFTER, CONCAT with one to eight arguments and ENCODE_FOR_URI.
  Use ASCII for compact UCASE and LCASE. LANGMATCHES accepts tagged strings and
  folds ASCII case. Wide schema:name projections also allow STR, LANG,
  STRDT to xsd:string, xsd:string, STRLANG, CONCAT and ENCODE_FOR_URI
  under the [final projection limits](exact-order.md#final-projections).
  Longer strings allow equality. Tagged strings match only when both their
  text and normalized language tags match. The compiler checks
  predicate bounds and derived lengths, including concatenation separators,
  against the [signed schema](../../merkle-credentials/SKILL.md#signed-tables).
- STR accepts short text and short IRIs up to twelve bytes. Use LANG and
  DATATYPE for recognized types, STRLANG with a fixed valid tag, STRDT with
  a fixed plain string and datatype, and IRI or URI with an absolute literal.
  SHA256, SHA384 and SHA512 require public plain string literals.
- REGEX accepts a fixed short ASCII pattern of letters, digits, space,
  underscore or hyphen, optionally anchored at one end. REPLACE maps one
  such fixed character to another. For Unicode, casts and additional patterns
  see [signed name views](exact-order.md#signed-name-views).

Use up to 16384 query bytes, 96 nodes, 256 parameters, sixteen columns and
8192 candidate rows per node and up to 100,000 work units. Nest at most 16
levels of LIMIT, OFFSET, MIN and MAX in total. Release at
most 256 rows or triples within a one MiB carrier. A single possible
blank column can use one label per row. Multiple interacting SELECT
columns and interacting graph blanks allow up to five distinct labels. CONSTRUCT accepts up to
32 template triples and 256 candidates before deduplication.
Unsupported syntax and public limits return `Error::UnsupportedQuery` or
`Error::Capacity`. This includes DESCRIBE, dataset clauses, SERVICE even
with SILENT, Update, NOW, RAND, UUID, STRUUID, BNODE, MD5, SHA1,
unregistered calls and other casts. Domain checks are conservative even
when a filter could narrow the domain. The released answer must fit the
requested result count, byte limits and blank-label budget. Results are
never truncated to fit.
The draft carrier still needs independent review.

### Joining public tables before setup

For two public inline tables in a positive, uncorrelated graph pattern, call
`Plan::join_public_values("VALUES ?x { 1 2 2 }", "VALUES ?x { 2 3 }")?`.
Insert the returned clause in place of both tables before constructing the
request. The example retains two occurrences of 2, so a subsequent GROUP BY
counts both. Each compatible pair contributes once. Shared bound variables
must have identical RDF terms and an unbound cell takes the other binding.
Use absolute IRIs and standalone clauses. The helper caps pair comparisons,
output rows, bound cells and query bytes. Ordinary admission still applies.

This unaudited preprocessing step uses only caller-supplied public data.
Review the replacement query and use its own setup and pins. The proof covers
that query alone. Keep the original tables for independently checking the
rewrite. Do not use this to substitute private inputs or a correlated pattern.

### Calculating with a disclosed column

After verifying a SELECT answer, use
`answer.calculate_released("name", ReleasedOperation::Upper)?` for a local
one-column result named `result`. The other operations are `Lower`, `Str`
(including long IRIs), `Sum` and `Average`. The engine receives RDF terms
directly and applies SPARQL 1.2 with strict numeric capacity. Decimal arithmetic
uses the engine's i128 lane. Integer arithmetic stays within i64. The input
must fit 256 rows and the public expression budget. Only use data already
authorized for disclosure. The calculation is unaudited and carries no proof.
Keep the verified answer and recompute locally when sharing the calculation.

### Five linkable credentials

The experimental, unaudited `five-linkable-slots` Cargo feature on
`sparq-zk-exact` permits a request with both credential counts set to five
for a single linkable issuer. Enable it on both endpoints. Cargo unifies
features across dependents, so check the final build. Use `Request::explain`
for this method, fresh setup and a new verifier pin. Linkable signatures
reveal stable identifiers. Existing consent, distinct credential, size and
work checks still apply. The default build, generic plan previews and hidden
methods retain the four-slot cap. See [audit scope](https://github.com/sparq-org/sparq/issues/8468).
