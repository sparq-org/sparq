# Exact ordering and projection rules

These rules apply to the experimental, externally unaudited `algebra-bn254-v12` request profile.
They affect unsliced orders and DISTINCT as well as pages. Upgrade holders and
verifiers together, regenerate setup and pins for the ordered constraint factors
and recreate all stored requests. Include in-circuit dateTime comparisons, graph
paths, direct compact birth-date sorts, repeated path endpoints and aggregates.
Even a closed IRI expression on a `LICWIDE3` credential depends on the resolver.
A profile mismatch fails before wallet selection. The endpoint upgrade alone
requires no credential reissuance. See the separate [IRIPATH2 migration](#relative-iris).

## Ordering and aggregates

Use the engine's input order for direct VALUES columns. A FILTER masks
occurrences in place even when it contains EXISTS. SAMPLE selects the
first eligible public occurrence. A ground EXISTS can enable or disable
the whole table. A private mask that can distinguish members refuses.
A retained nonempty outer scope rules out the public occurrence rule.
An independent SELECT inside EXISTS starts a fresh scope. For example,
`FILTER EXISTS { SELECT (SAMPLE(?x) AS ?pick) WHERE { VALUES ?x { 1 2 } } }`
can use the public table. Replacing that table with a private scan or
adding a per-row private lookup can distinguish members and refuses.
The planner also checks outer variable collisions in a subquery.
GROUP_CONCAT joins the kept terms in order,
including empty strings. DISTINCT keeps the first occurrence of each
term. In an empty group SAMPLE, MIN and MAX are unbound. For a direct
boolean VALUES column MIN keeps the first equal value and MAX the last.
For example, with `false` followed by `"0"^^xsd:boolean` the first term
is the minimum. Reversing the inputs changes the exact term.
A private mask on that VALUES column could disclose the first or last
eligible spelling. MIN and MAX over such a mask refuse before setup.

On `NUMERIC4` a direct default graph scan of amount, p or q authenticates
the engine's compact object order. Selecting its first object as SAMPLE
would reveal a bound on other group members. Use a grouping key, a constant
or at most one possible occurrence for a private sample. Other private
samples refuse before selection. MIN and MAX compare numeric value first, then take the
least and greatest object keys respectively. A FILTER can mask rows.
The proof keeps the winning key, RDF term and membership together. No
key or eligibility bit is released. Rebuild setup, pins and requests
for these operations and for affected table and window templates.

An ORDER BY sets the primary ranks. VALUES keeps input order within
each rank, including equal boolean spellings under a filter. A direct
signed quantity scan visits objects in compact order within a rank on
both full releases and pages. If a cut can distinguish subjects with
the same object, the scan uses the signed subject key too. For CONSTRUCT
only variables used in the template can distinguish the emitted triples.
A subject already compared as a primary key needs no second comparison.
On a complete release of subject and quantity ordered by subject, the
verifier can compare the visible quantity in either projection order.
A cut still needs the signed object order.
Direct copies through SELECT aliases and BIND retain the source order.
A subquery may export such a copy through a projection that preserves
occurrences. A hidden name rebound in an outer scope is a new binding.
For DISTINCT the first complete rank wins, even if the object key is
hidden. Recreate setup, pins and requests for changed templates.

Use ORDER BY **inside the query that takes the page**. An outer sort cannot
resolve an earlier choice. An observable unordered LIMIT or OFFSET over
a private scan or a mask that may select individual members refuses, even
if the scan has authenticated keys. A constant key such as `ORDER BY (1)`
or a key copied from a constant supplies no row operand and cannot
authorize that cut.

The planner traces each key back through its own BIND and SELECT
aliases. Unrelated bindings cannot establish
or cancel a key difference. For example, adding
`BIND(EXISTS { ?s :q ?y } AS ?ok) FILTER(?ok)` to a quantity scan
does not change the operand in `ORDER BY ?x`. If evaluating a key
requires an unavailable lookup, that example remains unknown. It cannot
supply an unbound value that enables a COALESCE fallback. An empty
`COALESCE()` produces an expression error if evaluated. It can leave a
BIND unbound, fail a FILTER or allow another fallback to run.

**Examples of admitted private pages.** Use `NUMERIC4`, one credential,
a result bound of 64, `PREFIX : <urn:payments:>` and the default checks.
Both `LIMIT 1` and `OFFSET 1` work after each query below. For the scan,
the two required triples can supply distinct ranks even with the extra
values in the list. For VALUES, the last two rows can meet both required
lookups. The [admission cases](../../../crates/sparq-zk-exact/src/tests/bags/windows/canonical.rs)
include both cuts, the corresponding refusals for tied or filtered rows,
and examples on either side of the shared row limit.

```sparql
SELECT ?s {
  ?s :p ?x
  BIND(EXISTS { <urn:a> :p 6 } AS ?b)
  FILTER(?b && EXISTS { <urn:b> :p 0 } && ?x IN (0,3,4,5,6))
} ORDER BY ?x
```

```sparql
SELECT ?x {
  VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 }
  BIND(EXISTS { <urn:a> :q ?x } AS ?b)
  BIND(EXISTS { <urn:a> :amount ?x } AS ?c)
  FILTER(?b && ?c && ?x >= 11 && (EXISTS { <urn:a> :category ?x } || ?x > 0))
} ORDER BY ?x
```

For other queries a legal pair can go untried even when both rows are
on the lists and the planner has rows left to spend. The planner needs
different final keys on two rows of the same example that satisfy the
original filters. Complete tie order, request checks and resource bounds
still apply. Use `Request::explain()` to check a particular query.

Only VALUES and scans on the signed predicate pages can supply this
evidence. A scan of a predicate outside that table refuses an observable
private cut, even when the credential has a complete triple table.
The check keeps complete VALUES rows together. For a direct signed
scan it tries subjects and objects independently, including blank subjects
where permitted and nonintegral decimals. In addition to the built-in
examples it tries up to four query IRIs for subjects and for IRI-only
account objects. Generic objects have separate allowances for quantities
and for IRIs and plain strings together. IRIs and plain strings share
four places per column. Live terms take priority. Fill the remaining
places with skipped terms and excluded endpoints together in query
parameter order, counting each RDF term once. When the opposite
endpoint is constant, skip a candidate before truncation if a required
negative lookup forbids that exact triple. For example, with `?s :p 1`
a required `NOT EXISTS { <urn:z> :p 1 }` rules out `urn:z`.
An exclusion of `<urn:z> :p 2` still permits that subject.
The planner gives key constants and same-page key lookups priority,
then required same-page lookups, then direct filter constants.
Other lookup terms follow. For example, the lookup in
`ORDER BY (EXISTS { ?s :p 2 })` on `?s :p ?x` can use the object
`2` even if a long `FILTER(?x IN (...))` mentions it last.

When a scan or a direct binding guarantees
that `?s` is bound, a required Boolean result passes through the
selected arm of `IF(BOUND(?s), …, …)` or its negation. With a nullable
guard neither arm is mandatory. Both arms undergo expression validation.
A filter that requires a variable to evaluate to true or false carries
that requirement through BIND and direct copies in scope. This also
works through single-argument COALESCE, equality with a Boolean literal
on either side and IN with a single Boolean literal. Conflicting
requirements give neither outcome priority. A binding used by both
arms stays live.

The planner skips known exclusions before counting examples. Only
unpinned quantities have three groups of four places each. Live
quantities come first, then quantities from skipped IF arms, then
quantities from excluded lookup endpoints. Within each group try written values first,
then the two closest fixed-point values on either side of each bound
as space permits. For example, the neighbors of `99` can use
every remaining live place without satisfying `ROUND(?x)>99`.
A skipped arm mentioning `3`, `100` and `101` can still supply a pair. The shared row limit applies
to all attempts. Quantity-only pages use the quantity budget. Name objects
use the plain string part of the second budget.
Direct subjects and their copies on `NUMERIC4` pages with signed subject
order use the issuer's complete IRI words up to 256 bytes. The scalar
IRI key elsewhere remains limited to 30 bytes.
Repeated RDF terms count once. An integer and a decimal can supply
separate examples even when their numeric ranks tie. The predicate and
schema can rule out any of these examples. Two schema-valid rows must
yield different final keys in the same example.

For a scan, first try the first two distinct required ground triples
on its own page together. With one credential and a two-row page,
those facts fill the page. If the first key ties, the planner can
check the next key on that same pair. For example, with required
facts `<urn:a> :p 0` and `<urn:b> :p 0`, the subject can separate
the rows in `ORDER BY ?x ?s` on `?s :p ?x`. When the two required
subjects have free objects, try the candidate objects for one subject
against those for the other, including live and fallback combinations.
A required ground fact fixes the object for its subject in this case.
A required lookup on the same subject binding, such as
`EXISTS { ?s :p 0 }`, fixes that object on both rows. A projected-away
or rebound name does not establish this correlation.

For these subject pairs, check necessary filter conditions on the source
before proposing auxiliary facts. A known false conjunct can eliminate
a pair. A missing auxiliary lookup stays unknown. Every surviving trial
must pass the original filters. On the first surviving tie, try the
remaining eligible keys on the same pair before trying more objects.
Each key still has to establish variation within its own example.

On the general scan path, a correlated lookup such as
`FILTER EXISTS { ?s :p 5 }` can also put the same written object
on the first two subjects early. Then visit the live objects of each
live subject in turn. Try rows that need fallback terms afterwards.
Keep at most two earlier rows for comparison with the next candidate.
If no comparison has a surviving row, keep the two most recent rows.
If only the new row survives, keep it. Prefer an earlier surviving row
on a tie. Keep the new row too if it qualified in one comparison and
another comparison was inconclusive. Charge both rows and recompute
both keys for every pair because EXISTS can observe either member.

A FILTER can fix an operand. For example,
`FILTER(sameTerm(?x,5)) ORDER BY ?x LIMIT 1` cannot use `?x` to
authorize a cut. The check recognizes equality, `sameTerm`, IN lists
with one common value and matching inclusive lower and upper bounds.
It follows constants, direct copies and Boolean tests through BIND
within their scope. A Boolean test can be required directly or through
equality or IN. For example, `BIND(?x=1 AS ?b) FILTER(?b=true)` fixes
the numeric rank of `?x`. Negation can turn a strict comparison into an
inclusive bound. Both possible alternatives of OR must imply the
restriction for the planner to use it when generating examples. A bound
test produces only canonical true or false. An identity comparison
against a different spelling cannot select that outcome.
For instance, `?x=5 || ?x IN (5,5.0)` fixes the numeric rank while
`?x=5 || ?x=6` leaves it free.

The planner keeps restrictions on all source columns, including those
seen only through joint VALUES rows or a lookup. It combines restrictions
through copies. For `sameTerm(?x,1) && ?x=1.0` the example must use
integer `1` in either conjunct order. Conflicting requirements supply
no example. For a fixed value the planner checks all recognized bounds
and exclusions. For instance, `?x=1 && !sameTerm(?x,1)` disallows the
integer spelling. An OR of identity tests for one value permits only
the named terms. The planner tries up to five distinct qualifying
spellings. Written restrictions and query constants take priority over
generated numeric alternatives. Leading zeros follow the sign. Decimal
trailing zeros must fit the signed scale. The planner checks the original
spelling against the issuer's byte limit before counting an example.
Boolean and temporal comparisons also distinguish term identity from
equal comparison values. On both VALUES and scans, the planner evaluates
the original filters, including computed operands, on each candidate.
Both candidates must pass every filter against the same pages.
Thus `?x IN (1,1)`
can leave integer `1` and decimal `1.0` tied under `ORDER BY ?x` while
`ORDER BY (sameTerm(?x,1))` can separate them. Resolve direct aliases
before pairing bounds or combining alternatives, even across a projection.
For filter membership the planner models one triple pattern with a
fixed predicate in the default graph, optionally guarded by BOUND.
GRAPH, directory lookups and other active forms outside this fragment
can prevent admission. Start with empty pages outside the source.
The planner keeps lookup parameters available to evaluate the original filter.
A required negative condition leaves the excluded pattern unseeded.
Its constant subject and object can still supply values for other rows.
For example, the planner can propose both category 1 and q 2 while
leaving category 3 absent. It still tests all three conditions on both rows.
When an alternative could add an excluded triple, the planner tries
the required positive patterns together before adding optional ones.
Repeating a required pattern inside an alternative preserves its priority.

Each distinct listed proposal can add one triple per candidate.
Repeated triples count once. The planner places each distinct triple
in the first available credential up to the public slot bound. Each
credential needs room for its two type triples, issuer and credential
subject. Each signed predicate has a separate limit. Under INDEXED3,
at most eight triples per credential can share a subject across all
predicates. Two credentials can therefore supply nine different facts
for the same IRI in the merged default graph. For one pattern, also
try each candidate alone. For several, also try the first two separately.
For each source pair, count a set of auxiliary triples just once after
substitution and capacity checks. A proposal that adds no facts repeats
the initial empty-page check and costs no further rows. For example,
an integer subject cannot seed a triple. Both rows can propose
the same fixed triple in `EXISTS { <urn:a> :q 1 }`. Distinct triples
on the same page still give distinct trials. If required lookups
need different auxiliary pages, a single pattern would leave
at least one required page empty. Skip those individual trials.

`Plan::explain()` uses the schema and public bounds. For an actual
request, `Request::explain()` checks the credential policy too.
Requiring a status entry reserves its link, type, list, index and purpose.
When every allowed issuer requires holder binding, reserve the confidence
method link, Multikey type and public key. With partial scope the example
can use an issuer outside that scope. Each issuer IRI must fit the
signed table’s 256-byte limit. `Setup::generate_for` checks the same
bound before planning, even before the verifier key is pinned. If `earliest_created` is later than
`validity_time`, the creation time cannot serve as the start of validity,
so every eligible document needs an explicit `vc:validFrom`.

A request must also pass the schema check used when decoding a setup.
The planner can reuse the request search when every attempted lookup,
including those from failed keys, is independent of policy and all
proposed triples fit alongside the required facts. For example,
`EXISTS { ?d a ?type }` with fresh variables already holds under the
schema. A policy can add a specific type such as a status entry.
An integer cannot be a triple subject, so a `vc:validFrom` lookup
with an integer subject always fails, even under an explicit start policy.
An unexecuted lookup in a skipped branch consumes no document facts.
When a lookup or the remaining capacity can change, repeat the search
under the schema alone. The two searches
share the 512-row limit. A schema search that cannot establish variation
or exhausts the remaining rows causes `Request::explain()` to report a
refusal even if the request search succeeded.

Setup decoding recompiles the query. Candidate priorities can change
admission between compiler revisions within v12, including for existing
setups. Pin the same revision on both sides and recheck setup loading
and request admission before upgrading.

All lookups read the same pages within an attempt. A fixed predicate
assigned to the document page cannot occur on a listed predicate page.
A required predicate always matches a pattern with distinct, unbound
subject and object variables. A BOUND guard on either variable or
an already bound outer name preserves that match. The two required
credential types also match as fixed objects with a free subject.
No literal can match a subject or a `vc:issuer` object, where
`vc:` denotes `https://www.w3.org/2018/credentials#`. Other constrained
identities on required predicates can remain unresolved. An optional
predicate can be absent from an example, so
`NOT EXISTS { ?s <urn:other> ?v }` can pass. A real credential can
contain this predicate and exclude the row. For example, `EXISTS { ?s :q 1 }` and
`NOT EXISTS { ?s :q ?v }` cannot both pass on the same subject.
An unresolved test cannot pass a filter. Only the source page is
available for evaluating keys. The search can miss legal examples.
The original filters and all keys run on the actual data during execution.

The planner checks at most 32 distinct lowered keys and 512 example rows
per private cut. Each additional lookup trial charges both rows.
Direct keys and their copies retain priority even when a filter uses
a computed binding. The planner shares a check for repeated operands. Repeated expressions share the check when their parameter
slots refer to identical RDF terms. Integer `1` and decimal `1.0` remain
distinct here. This leaves execution order and ASC or DESC unchanged.
Exceeding either budget refuses the cut before setup.

A projected variable absent from the input schema and a VALUES column
containing only UNDEF cannot distinguish ties. Missing domain analysis
for a potentially bound variable still refuses. Joining one all-UNDEF
row adds no bindings or occurrences to the other input.

When a first variable is guaranteed bound and COALESCE has a fallback,
a complete single-column release can use the same public sort as the
direct variable, including through successive BIND and SELECT copies.
A count can pass through these copies without requesting unobserved
inner ranks. Nullable inputs keep their fallback and a cut
that determines DISTINCT membership still needs its ranks. The planner
checks discarded expressions for validity, scope and selection policy.

For example, `SELECT (IF(?c=<urn:food>,"Y","N") AS ?k)
{ ?s <urn:payments:category> ?c } ORDER BY ?k LIMIT 1` can use the IRI
in its key. The separate tie check still applies. Projecting `?c` and
ordering by `(?c=<urn:food>)` could tie two different categories.

`Request::explain()` checks complete tie order first. For example,
`SELECT ?s { ?s :account ?x } LIMIT 1` under `NUMERIC4` can report
`slice input order is not determined` with or without `ORDER BY (1)`.
Once that check passes, it distinguishes a missing order
(`unordered slice may distinguish private members`) from a key
whose variation the planner could not establish
(`private slice ORDER BY key variation not established`).
The latter can include useful expressions such as thresholds beyond the
tested values or a key computed across a join.

When lowering BIND, FILTER and ORDER BY, a constant or a variable known to be
bound on every live row ends COALESCE. The remaining arms still undergo
syntax, scope and selection checks, including branches skipped by IF or
Boolean short-circuiting. They add no page reads or comparator
work. An optional column or a VALUES column containing UNDEF needs its
fallback. Empty VALUES guarantees each listed column on every live row
because there are no live rows. On a guaranteed quantity, `COALESCE(?x,1) * 0` always sorts as zero. With an unbound
input a zero product can still distinguish an error from a number.
Integer and decimal zero tie in numeric order but can differ inside
`sameTerm`. An IRI compared to itself with `<` can raise a type error
where the same comparison on an integer yields false.
Within a tied rank the answer can still
reveal encounter order. Public VALUES order remains available.
A ground existence check may enable or disable a whole public table.
A cut can affect a join, filter, group or DISTINCT even under a final ASK.
An effective sort key that may contain a private blank node can also
cause refusal, including when that key is projected away or already
released. Replacing a blank label with a public ordinal can change the
pattern of repeated answers. For `SELECT ?s { ?s :p ?x } ORDER BY DESC(?s)`
use `NUMERIC4` with its signed IRI subject guarantee. The wide profile
allows blank subjects on that predicate.

A projection followed by a global non-distinct `COUNT(*)` can use
just the number of occurrences in a page. The same applies to an ASK or
EXISTS that only tests for a row. These pages compare the live count to
the offset and limit. They can skip unused sort keys and ranks
through nested ORDER BY clauses and direct copies (SELECT aliases and BIND).
A DISTINCT inside that projection still checks full tuple equality. A page below DISTINCT must retain
the rows that determine which distinct tuples survive. Discarded keys
still undergo syntax, scope and selection checks. A filter or join
consuming the page still needs actual rows. LIMIT zero discards every row.
Use `Request::explain()` to check admission before wallet access.

The parity reference uses the canonical compact build. Enable
`sparq-core/compact-index`. For the
default graph, intern the IRIs in raw UTF-8 order in a fresh `Dict`.
This places `urn:a` before `urn:a0`, even though the closing angle bracket
in a rendered IRI would reverse that comparison.
Then intern the triples in N-Triples object spelling order and use
`Graph::from_parts`. Preserve the named graphs with `Graph::extend_named`
if needed. The predicate index visits object first, then subject.
Ordinary numeric literals follow dictionary order. Canonical integers
from zero through 1073741823 are inline and follow them in numeric order.
The default six-index build can visit subjects first. Other dictionary
assignments can also change the selected member. Use unique order
keys for portability.

The planner checks every ordered result and every observable page
before setup. A primary tie must imply the same output tuple or have
a complete encounter order. When the released object resolves the tie,
the verifier compares that column at its projected position. This also
works for a long IRI whose signed identity is a hash. A page that
discards objects cannot use those objects as public evidence.
With `PREFIX : <urn:payments:>` and `NUMERIC4`, the full release
`SELECT ?s (?v AS ?x) { ?s :account ?v } ORDER BY ?s` uses the
visible account IRI to order ties within a subject. Adding `LIMIT 1`
refuses because this page has no signed object rank. For quantities,
a full release of the object and direct copies uses that object once.
A cut through tied copies needs only the signed object rank.
Recreate setup, verifier pins and stored requests for affected ordered
releases, DISTINCT projections and page counts before using them.

Numeric value equality alone cannot distinguish `01` from `1`. For
example, `SELECT ?x { ?s :p ?x } GROUP BY ?x ORDER BY ?x` over
`NUMERIC4` refuses because grouping removes the scan order. A mixed
blank and IRI object domain can also cause refusal. Hashed identities
never supply an order. A final reversible projection ordered by its
sole output uses that output directly. DISTINCT keeps the best rank for a repeated projection, including
when a key is hidden. REDUCED preserves duplicates. Only outer ORDER BY
controls release order.

`COUNT(*)` preserves pattern occurrences. `COUNT(DISTINCT *)` compares the visible
bindings and ignores internal pattern witnesses. The default engine and the exact
profile both skip missing variable bindings in SUM and AVG, including from OPTIONAL.
This compatibility rule diverges from [SPARQL ListEval](https://www.w3.org/TR/sparql11-query/#aggregateAlgebra),
which retains a missing operand as an error.
An exhausted COALESCE is an expression error. IF uses the selected branch.
For SUM or AVG an active error makes the aggregate unbound even with DISTINCT,
except that AVG returns integer zero when COUNT is zero. DISTINCT uses RDF
term identity across stored and computed values. Use ground operands for
SAMPLE, MIN and MAX. A grouping key has one RDF identity per group. Other
eligible extrema include direct VALUES columns of canonical integers or
booleans and the signed quantity scans above. An unrelated read cannot
establish an operand's order. The engine checks GROUP BY aliases in source order. For example,
`GROUP BY (?x AS ?k) ?k` reads the fresh alias. Reversing the two keys
tries to assign to a name already in scope and fails. In the exact
profile omit the repeated key and use just `GROUP BY (?x AS ?k)`.

## Numeric expressions

To match the default engine on signed 64-bit overflow, convert both operands to binary64
before the operation and round the result to nearest with ties to even.
Negating the minimum signed integer and applying ABS to it also produce doubles.
This fallback is engine-specific. Its strict numeric mode can report a capacity error.
The supported promotion range contains only finite, integral results.
A subsequent addition, subtraction or comparison requires an integral peer
of magnitude at most `2^53`, including scale-zero decimals. Permit up to 31 further additions or subtractions.
Admission refuses multiplication, division, SUM, AVG, MIN or MAX of a possibly
promoted value. Decimal precision and scaled magnitude limits still apply.
Casting to integer truncates toward zero. A result outside signed 64-bit
range is an expression error, which COALESCE can recover from.

## Final projections

For a wide SELECT over a single required default-graph triple pattern,
project one expression of its bound variable. Filters may precede the projection.
The byte preview includes actual JSON framing and worst-case escaping for this
column. Fixed affixes or language tags can vary within the same setup layout.
The statement binds each request and its exact output.
The plain `https://schema.org/name` object accepts up to 128 UTF-8 bytes.

- STR, xsd:string and STRDT to xsd:string preserve that plain literal.
  LANG returns the empty string while the circuit proves the matching multiplicity.
- STRLANG accepts a fixed valid language tag of up to 128 bytes.
  CONCAT accepts the variable once and fixed simple strings, at most eight
  arguments and 128 fixed bytes in total. ENCODE_FOR_URI can return up to
  384 bytes and uses canonical percent escapes.
- STR also works on guaranteed IRIs of up to 256 bytes, including a
  `NUMERIC4` quantity subject or account IRI object.

For the reversible operations the verifier recovers the source solely from
the answer, checks the complete forward image and binds its source identity
to the proof. The presentation contains no additional lexical input.
These limits apply only to the final output. Nested expressions, private filters,
grouping and hidden ordering keys still use the ordinary expression bounds.

## Closed SELECT preview

Use this separate structural check before considering native evaluation.
It never evaluates a query, selects a wallet or switches proof methods.
Success gives no evidence of credential possession or of a fact about a
credential. It does not guarantee admission, bounded expression work,
deterministic output or a supported proof.

The exact planner checks the original query before using the age shortcut,
rebuilding a setup or choosing a layout. On every form and schema omit
VERSION or use only `1.1`. ADJUST calls refuse even in a skipped arm of a
data-reading query. The exact planner passes the original bytes to the
production parser. Use `\u` and `\U` codepoint escapes in strings and
IRI references only. They refuse outside those tokens, including in
comments. An escaped backslash inside a literal remains literal data.
Both source nesting and algebra depth, including expressions and paths,
are limited to 96. A data read goes to ordinary lowering.

The structural preview has its own narrower grammar. For example, the
exact planner can use bounded table operations over VALUES, including
joins, UNION, MINUS and subquery slices, without native execution.
It can also check SUM and AVG of integer additions, subtractions and
multiplications over bound VALUES columns when all intermediate magnitudes
and the aggregate fit a signed 64-bit integer. Use `Request::explain()`
to check a specific request. Every LIMIT or OFFSET, including an inner
cut, requires a positive credential minimum.

```rust
use sparq_zk_exact::{ClosedSelectPreview, SelectClassification};
let SelectClassification::Admitted(preview) = ClosedSelectPreview::classify(
    "VERSION '1.1' SELECT ?x { VALUES ?x { 3 1 1 } } ORDER BY ?x LIMIT 2",
).unwrap() else { panic!("expected a constant query") };
assert_eq!(preview.versions, ["1.1"]);
assert_eq!(preview.row_bound, 2);
assert_eq!(preview.descending, Some(false));
assert!(preview.engine_budget().strict_numeric_capacity);
```

Only `Admitted(preview)` passes the structural screen. `Reads { versions }`
indicates a data access such as GRAPH, a dataset clause or EXISTS.
`ReadFreeUnsupported { versions }` covers constant queries outside the
profile, including UNION of VALUES. Syntax errors, unsupported labels,
over-limit source nesting and non-SELECT forms return an error.

`versions` preserves declarations in order. `ebv` identifies only the
effective Boolean value rule. The default and 1.1 give `Rec2013`. Both
1.2 and 1.2-basic give `Draft20260912`. Conflicting or unknown labels
and Unicode escape markers anywhere in the source refuse.

Start with the empty pattern or constant VALUES. Projection, aliases,
filters, DISTINCT and grouping must preserve independence throughout.
Use COUNT(*) or COUNT on a literal, IRI or a fully bound VALUES column.
A column aggregate requires VALUES as the immediate child of the group.
Even FILTER(true) between the two prevents admission. Arithmetic expressions
are permitted outside those aggregates. Join, LeftJoin (OPTIONAL), Lateral,
Union and Minus are the excluded binary graph operators.
MIN, MAX, SUM and AVG require direct canonical signed integer columns
without UNDEF. For SUM and AVG the sum of absolute values must fit a signed
64-bit integer. The check rejects graph access, paths,
dataset clauses, external or volatile calls, EXISTS, REDUCED, triple terms
and directional literals, even in unused branches. Plans reject ADJUST on
every query form, including calls skipped by short-circuit evaluation.

The source limit is 16,384 bytes. A scan limits nested delimiters to 96
before parsing, skipping strings, IRIs and comments. Algebra and expressions share a depth
limit of 96. Use at most 16 columns per projection or VALUES block and
256 rows at each node before cuts. `row_bound` includes duplicates.
`descending` is `None` for a bag. Order only the sole projected variable.
LIMIT or OFFSET must be outermost. The bare key must come from a VALUES
column through at most filters and DISTINCT. Check its entire domain,
including discarded rows, for canonical integers or simple strings,
allowing UNDEF. For every unsliced order, check the same domain over
the complete output at evaluation, including computed keys.

`engine_budget()` returns the selected Boolean rules, strict numeric
capacity and cooperative limits of 256 rows and 16 MiB. Apply it only
after bounding all intermediates and expression work separately. Treat
capacity errors as refusals before wallet access.

## Closed public patterns

On a wide schema, use a closed SELECT over public VALUES or the unit
pattern. Both endpoints compute the typed cells before setup. For example,
the following query returns `true` and `"axbx"` even when the wallet has
no name triples.

```sparql
SELECT (REGEX(?s, "^a.*c$") AS ?match)
       (REPLACE("a1b2", "[0-9]", "x") AS ?masked)
WHERE { VALUES ?s { "abc" } }
```

Use fixed plain strings of up to 128 UTF-8 bytes for the pattern, optional
flags and replacement. The pattern can have a leading `^` and a trailing
`$`. Combine literal characters, wildcard `.`, nonempty ASCII alphanumeric
groups such as `(ab)` and classes such as `[a-f0-9]`. A range stays within
digits, uppercase letters or lowercase letters. Each atom can take one
greedy quantifier from `?`, `*`, `+`, `{n}`, `{n,}` or `{n,m}`. Explicit
counts range from zero to 128. Escapes, alternation and nested groups
fall outside this subset.

The wildcard `.` follows [XQuery 1.0 and XPath 2.0 Functions and Operators](https://www.w3.org/TR/2010/REC-xpath-functions-20101214/#flags)
(F&O 1.0). It matches carriage return (CR) and excludes line feed (LF).

Omit the flags or use `""` or `"i"`. With `"i"`, use ASCII patterns
excluding I, K and S in either case, including inside ranges. REPLACE
requires a pattern that cannot match the empty string and a literal
replacement without a dollar sign or backslash. These restrictions keep
the accepted patterns within the shared [XPath matching and replacement rules](https://www.w3.org/TR/2010/REC-xpath-functions-20101214/#string.match).

For a single projected variable, use an unsliced `ORDER BY ?v`,
`ASC(?v)` or `DESC(?v)`. DISTINCT can accompany this final order.
Both endpoints execute the inspected query with `sparq_engine` before
choosing a layout. They require the same typed rows, including duplicates
and unbound cells, in the same sequence for ordered answers. A mismatch
refuses admission. Use a positive minimum for Boolean values projected
with AND, OR, IF or NOT. AND and OR combining FILTER tests alone do not
impose this minimum. An evaluated NOT test does.

For closed MIN and MAX use a direct VALUES column of bound canonical
`xsd:integer` terms in the signed 64-bit range, or a bound boolean column
on the circuit table path. For example, `MIN(?x)` over `VALUES ?x { 1 2 1 }`
qualifies. The structural native preview remains narrower.
Closed projections also support Unicode case mapping, numeric casts,
floating-point expressions and relative IRIs with BASE.

Check `Request::explain()` before generating setup.

- `public_projection` indicates that the setup uses a folded VALUES leaf.
  An ordinary relation is checked against the native result. For a fold
  the engine supplies the cells and the planner checks that the encoded
  leaf reproduces them. A keyed group also requires independent lowering
  of the original group before folding. The original v11 pattern
  and order rules apply to the whole query, including skipped branches.
  A formerly ordinary query tries that layout first. If lowering fails,
  `ordinary_failure` reports the reason even when folding succeeds and
  `first_failure` is empty. If a development build used a different
  layout, regenerate its setup, pin and stored requests. This includes
  development builds that placed unbound cells in sorted order inside
  a folded leaf and queries affected by corrected GROUP BY aliases.
  The registered leaf precedes the final order. When it mixes bound and
  unbound cells, use a direct VALUES projection, variable alias or
  REPLACE on a variable. The input column must determine all unbound
  positions. The planner evaluates the original query once and checks
  the final sequence. It refuses an indeterminate original layout.
  An unordered FILTER that skips an expanded pattern by short-circuiting
  refuses when the previous layouts could disagree on the minimum.
- Before native execution, each intermediate lexical value and annotation must
  fit 16,384 bytes. The shared 100,000-unit work limit includes estimated
  expression bytes across all possible input rows, including duplicates,
  BIND aliases and lazy branches. Decimal products add the fractional
  scales even for small mantissas. For case conversion allow one byte
  per known ASCII byte or up to six per byte otherwise. For REPLACE, multiply the input width
  by the replacement width in bytes, using a factor of at least one.
  A short STRLEN result can still exceed these conservative bounds.
- A folded SELECT uses one parameter per bound cell up to 256. Above
  that count, identical RDF terms share a slot in order of first use.
  A different repetition pattern changes the setup shape even when
  the numbers of rows and columns stay the same.
  Different lexical forms, datatypes or languages remain distinct.
  More than 256 distinct terms fail admission. All row counts remain exact.

For a private input use the narrower rules below.

## Signed name views

For a fresh `TEXTMAP1` credential set the issuer schema to `columns::TEXT_SCHEMA`.
Use a single projection over the default name page with two distinct variables.

```sparql
SELECT (UCASE(?name) AS ?upper) WHERE { ?s <https://schema.org/name> ?name }
```

The issuer derives complete columns of Unicode upper and lower case, scalar
length, absolute IRI and the xsd:integer, boolean, decimal, float, double and
dateTime constructors. Import reconstructs those columns. The circuit opens
the selected signed column alongside the original triples. The issuer attests
their correspondence. Duplicate triples across credentials merge before the
operation. Distinct inputs can produce repeated outputs. A failed cast or
invalid absolute IRI leaves the cell unbound and retains its row. IRI and URI
here require no BASE declaration and reject a relative value as an expression error.

The circuit also uses fixed-width private UTF-8 columns for STRSTARTS, STRENDS,
STRBEFORE, STRAFTER, CONTAINS and LANGMATCHES with a fixed plain second operand.
SUBSTR accepts a start of one and a fixed nonnegative integer length in code points.
REGEX accepts a literal pattern without metacharacters, optionally anchored at
one end. Flag `i` accepts a single ASCII letter except I, K and S in either
case, optionally followed by `+`. These letters have non-ASCII case variants.
The exact profile declines the engine extension `q`. REPLACE substitutes one
ASCII alphanumeric with one ASCII byte excluding the dollar sign and backslash.
Unsupported patterns and replacements fail admission.

Each input string and pattern fits 128 UTF-8 bytes. The output of case conversion
can be longer. Use `Request::explain()` to check the public bounds. An outer
ORDER BY on the entire released column is allowed. These views cannot feed
hidden filters, joins, grouping, DISTINCT or a cut. The verifier reconstructs
packed pattern words from the request. Equal byte lengths with the same
operation, alignment and wildcard mode can reuse setup. The request still
binds the precise pattern. The proof carries only the requested answer and
the usual presentation fields.

### Relative IRIs

Issue `IRIPATH2` separately for a terminal IRI or URI expression on the same
name scan. Provide a public absolute BASE of up to 256 UTF-8 bytes. Bases
with authority may include arbitrary path segments. Other bases admit at
most one leading slash and no further slash in the path.

```sparql
BASE <https://h/a/b>
SELECT (IRI(?name) AS ?v) WHERE { ?s <https://schema.org/name> ?name }
```

Use fresh issuance, setup and verifier pins when migrating from `IRIPATH1`.
The issuer signs roots over suffix digests and prefix selectors. The verifier
derives prefix candidates from BASE and matches the reconstructed suffix
digests. An invalid reference keeps its row with an unbound result. The
public answer can contain IRIs assembled from both the base and the input.
Resolution removes literal dot segments from relative paths, including
inherited directories and paths in references like `//other/a/../b`.
Relative BASE and PREFIX declarations and angle-bracket references use
the same resolver. Following the example's BASE with `BASE <//other/a/../b>`
makes `IRI("")` inherit `<https://other/b>`.
If the same graph also contains `//other/b` on a different subject,
the example above returns two copies of `<https://other/b>`. Absolute
operands, percent-escaped dots and query and fragment data retain their
spelling. The resource report marks these results as `SignedIdentity`.

### Terminal products

With `NUMERIC4` select a private quantity squared or multiplied in either
order by a finite xsd:double literal. Use one default graph quantity scan
with distinct subject and object variables. Project only the product.

```sparql
SELECT (?x * 1.5e1 AS ?v) WHERE { ?s <urn:payments:p> ?x }
```

The verifier reconstructs the inclusive interval of inputs that round to
each double result. An exact square uses the magnitude of its square root.
The relation checks datatype, range and multiplicity. The original decimal
scale affects overflow. This route cannot serve as a general intermediate
floating-point expression.

Read the `WidthEncoding` of each reported expression. For `Term` the
`magnitude_scaled` field bounds fixed-point values. For `SignedIdentity`
use lexical and IRI byte bounds. For `Product` use lexical and fractional
widths. Both latter encodings leave the magnitude field unused at zero.

## Exact result bytes

The [SELECT fixture](../../../crates/sparq-zk-exact/src/tests/select-numeric-vars.json)
contains the compact `result` object for this query. Ignore the file's final line feed.

```sparql
SELECT ?2 ?10 WHERE { VALUES (?2 ?10) { ("two" "é") } }
```

Keep the projection array in query order, `["2","10"]`. Write the binding
members in string order, `"10"` before `"2"`. Encode `é` as UTF-8.
Changing it to `\u00e9` preserves the JSON value but changes the bytes.

These examples take the parsed SELECT result as `result` and return its
compact bytes. Use them for the result object only. The service also
checks the encoding of the surrounding presentation.

In Python, sort the keys and disable ASCII escaping.

```python
import json

encoded = json.dumps(result, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode("utf-8")
```

In JavaScript, write sorted members directly. Rebuilding an object first
lets `JSON.stringify` put integer keys back in numeric order. Compare keys
by Unicode code point, including characters outside the BMP.

```js
const utf8 = new TextEncoder()
function compareKeys(a, b) {
  const x = utf8.encode(a)
  const y = utf8.encode(b)
  for (let i = 0; i < Math.min(x.length, y.length); i++) {
    if (x[i] !== y[i]) return x[i] - y[i]
  }
  return x.length - y.length
}

function compact(value) {
  if (Array.isArray(value)) return "[" + value.map(compact).join(",") + "]"
  if (value === null || typeof value !== "object") return JSON.stringify(value)
  const members = Object.keys(value).sort(compareKeys)
    .map(k => JSON.stringify(k) + ":" + compact(value[k]))
  return "{" + members.join(",") + "}"
}

const encoded = utf8.encode(compact(result))
```

For CONSTRUCT, sorting `Construct::json()` this way reproduces the
presentation's `resultGraph`. The statement binds canonical N-Quads
from `Construct::nquads()`.
