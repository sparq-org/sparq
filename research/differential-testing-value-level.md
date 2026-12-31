# Value-level multi-oracle differential testing

**Status** – implemented in `sparq-difftest` and `sparq-bench fuzz` (design sq-qcnn.2,
epic sq-qcnn). Nodes E ([#2927](https://github.com/sparq-org/sparq/issues/2927)),
F ([#2926](https://github.com/sparq-org/sparq/issues/2926)) and
G ([#2925](https://github.com/sparq-org/sparq/issues/2925)) add the Jena adapter,
pairwise triage and the nightly job. Oxigraph runs by default. Apache Jena ARQ
is opt-in with `--jena`. **rdflib remains optional and has no adapter or CI job.**

## 1. Why compare three engines?

At the original baseline (`4d125edf`) the query fuzzer compared solution counts with
Oxigraph and checked order for one projected variable. Its existing multiset check
compared two serialisations produced by sparq itself. A wrong binding with the right
count could pass. With two engines a disagreement also left the source of the error
open, and an assumption shared by both implementations could go undetected.

The [generator](../crates/sparq-bench/src/fuzz.rs) still derives one Turtle graph
and one query from a SplitMix64 seed and category. The harness evaluates sparq as
the engine under test and obtains reference answers independently. The internal
`query_json` versus materialised JSON check and `count()` versus solution count check
remain separate. A reference disagreement cannot excuse either failure.

## 2. Term-by-term comparison

### 2.1 The comparison model

[`Answer`](../crates/sparq-difftest/src/answer.rs) carries a table, a boolean or a
graph. A table has a header and a sequence of maps from variables to RDF terms.
A projected variable can be absent from a row, including every row. This represents
an unbound variable and distinguishes it from a binding to the empty string.

| Query form | What must match for each pair |
| --- | --- |
| Unordered SELECT | Projected variable set and multiset of whole mappings, including duplicates |
| SELECT with ORDER BY | Same sequence of sort-key groups, with the same bag of rows within each tied group |
| ASK | The boolean itself |
| CONSTRUCT or DESCRIBE | Graph isomorphism under one blank-node bijection |

The generator uses projected variables, optionally wrapped in `ASC` or `DESC`, as
sort keys. Direction affects the sequence of groups. An unmodelled sort expression
would fall back to an unordered check, so the generator tests reject such shapes.

### 2.2 LIMIT and OFFSET

A window can cut through a tie. When the order omits any projected variable, engines may
legitimately choose different bindings. Check the header and cardinality and count
`skipped(row-choice)`. Without any order, each row also has to come from sparq's own
answer to the query without the window. The generator also emits windows whose keys
cover all projected variables. Those get the full ordered comparison. The generator
avoids an arbitrary subquery window feeding a join, where even the final count can vary.

### 2.3 Independence of the comparator

Using sparq's own value model to normalise both sides could reproduce the same
error on every side. [`sparq-difftest`](../crates/sparq-difftest/src/lib.rs) has
no sparq dependencies. It owns the RDF term, numeric, temporal, multiset, ordering,
blank-node and reviewed filter rules. The two in-process adapters copy term
components from `oxrdf`. The Jena adapter decodes JSON cells into the same model.
No pair is judged by comparing engine-rendered text.

All pairs share the comparator. An error there could affect every comparison, so
its rules have direct tests, including cases where lexical forms, datatypes,
numeric precision, unbound variables and row multiplicities matter.

## 3. Normalisation and its limits

### 3.1 RDF identity and cross-store values

Strict RDF term equality preserves lexical form. A plain literal and an explicit
`xsd:string` are equivalent, and language tags compare case-insensitively.
For example, `"01"^^xsd:integer` and `"1"^^xsd:integer` are distinct RDF terms.
The sparq serialisation check uses this strict rule after parsing both JSON results.

The original design proposed strict identity for every data-sourced binding.
Oxigraph can change lexical forms on load. The cross-store check therefore uses
value-canonical keys for stored and computed terms alike. All adapters fold derived
integer datatypes such as `xsd:int` to `xsd:integer`. The comparison can miss changes
in spelling and distinctions within that family. Other primitive datatype IRIs
remain part of the key.

### 3.2 Numeric values

Integers beyond the exact range of a double and decimals differing only in their
last digits need arbitrary precision. The numeric module uses `num-bigint` and
`bigdecimal`. It handles the XSD floating-point specials and signed zero. An
`xsd:float` is read with 32 bits, so two spellings of one float are equal. A NaN
has a stable multiset key even though an equality or greater-than filter involving
NaN is false. A numeric decision and an RDF term comparison answer different questions.

### 3.3 Temporal values

The independent temporal module normalises timezoned instants and keeps bare
dates distinct from timezoned dates. Mixing the two can yield an indeterminate
order within the ±14 hour timezone range. Durations also have a partial order,
as a month and thirty days illustrate. The generator projects these families
but restricts its temporal range filter to timezoned instants.

### 3.4 Blank-node isomorphism across oracles

[`iso`](../crates/sparq-difftest/src/iso.rs) uses independent RDFC-1.0 labelling
through `rdf-canon`. For a solution table it represents each row by a fresh node
and each binding by a labelled edge. Canonicalising the entire table preserves
duplicates and forces the same blank-node mapping across rows. A per-row mapping
would lose the distinction between a shared node and two distinct nodes.

For ordered tables, a second check masks local blank labels and keys whose order
depends on the relative order of distinct blank nodes. A labelling error, including
an unsupported triple term or a complexity limit, produces counted `triage(iso)`.
It supplies no evidence of agreement. The random input generator is blank-node-free.
Dedicated fixtures exercise the blank-node comparisons.

## 4. Generator coverage

The 21 categories cover basic graph patterns, filters and equality, optional
patterns, unions, MINUS, windows, DISTINCT, ordering, paths, aggregates,
subqueries, EXISTS, VALUES, BIND, GRAPH, anti-joins, typed columns, string
functions, ASK and graph queries. The `construct` category includes DESCRIBE.
Typed columns include booleans, dates, durations, high-precision decimals,
integers beyond i128, floats and doubles including infinities and NaN.

Two thirds of the `strfn`, `bind`, `typed` and `aggregate` seeds nest calls of the
[function library](../crates/sparq-bench/src/fuzz/functions.rs). A test checks that
every function, aggregate and cast of SPARQL 1.2 is generated. Jena 5.2 can't parse
triple terms and base directions, so Oxigraph alone checks those. The module's table
lists the calls that are left out because a specification leaves the result open or a
reference gets it wrong.

Three quarters of the `bgp`, `optional`, `union`, `minus`, `exists`, `subquery` and `graph`
seeds [nest patterns at random](../crates/sparq-bench/src/fuzz/patterns.rs), with the operator
of the category in the outermost group. Tests, computed values and inner groups share a
small set of variables, so they often name one that is bound outside, is left unbound or is
out of scope. The module's table lists the combinations that are left out, among them
MINUS inside EXISTS, where the published readings of the standard differ.

The data of a query with GRAPH or FROM is [divided](../crates/sparq-bench/src/fuzz/graphs.rs)
over a default graph and three named graphs. Most statements are in several of them, so a
query that reads the wrong graph and a merge that repeats a statement both change the answer.
Queries also name a fourth graph, which doesn't exist, and graph names are nodes of the data.

The engine has other methods for larger inputs, such as sort keys in columns, joins through
hash tables, blocks of rows and several threads. One seed in 128 of the pattern, window,
path and aggregate categories therefore gets a
[graph of 300 to 31,000 subjects](../crates/sparq-bench/src/fuzz/large.rs) and a query that
fits it. The generator estimates the rows of each query and keeps its answer small enough
for Jena's worker. It leaves out patterns that pair all rows of two groups.

A third of the sequences of `update-fuzz` take the `WHERE` of their updates from the generator
of [nested patterns](../crates/sparq-bench/src/fuzz/updates.rs), over data in several graphs.
Their `DELETE` and `INSERT` templates use the variables of the pattern, also ones that a
solution leaves unbound or binds to a literal where only a node may stand. SPARQL 1.1 Update
removes the statements of all solutions before it adds any. Oxigraph 0.5 goes through the
solutions one by one. For an update with both templates, Oxigraph therefore only finds the
solutions, and the [harness](../crates/sparq-bench/src/update_fuzz/reference.rs) applies the
templates to them. A test compares it with Oxigraph on updates with one template.

SAMPLE and GROUP_CONCAT only see groups whose members are all equal, or a singleton
group, or project the length, which is independent of member order.
DESCRIBE is service-defined. A future difference in description policy would
need review, even if two implementations made the same choice.

## 5. The second oracle and divergence triage

### 5.1 The Oracle trait and protocol

[`Oracle`](../crates/sparq-bench/src/fuzz/oracle.rs) accepts the original data and
query. Oxigraph uses a fresh in-memory store and runs without its query optimizer,
which gives wrong answers for some nested patterns. Only the larger graphs need the
optimizer, because without it every join compares all pairs of rows. With `--jena`, the
[adapter](../crates/sparq-bench/src/fuzz/jena.rs) starts one JVM per invocation
and probes it with `ASK {}`. The [Java source](../crates/sparq-bench/oracles/JenaOracle.java)
uses ARQ in strict SPARQL 1.1 mode and a new plain in-memory dataset per case.
Both references read the data as TriG, of which Turtle is a part.
The Java runtime and Jena distribution are required only for this option.
An unusable `JENA_HOME`, missing `java` or failed startup probe stops the command.

Every query is also answered in the way of `sparq-server`: with a deadline, for which the
engine takes other paths, and as a stream of JSON. A difference between the two answers of
sparq fails the run. The harness builds the engine with the features that the server has.

Each UTF-8 line on stdin contains a JSON object with `id`, `data` and `query`.
Each reply echoes the id and carries exactly one of `solutions` (SPARQL Results
JSON), `boolean`, `graph` (arrays of three RDF cells), `unsupported` or `failed`.
The last two contain a reason. An unsupported query removes only that reference
from the case. A crash, timeout, invalid id, malformed reply or evaluation failure
fails the run. The adapter discards both pipes, never retries the failed seed,
and allows two restarts for later seeds. Request ids keep increasing across restarts.

### 5.2 Pairwise classification

[`triage`](../crates/sparq-bench/src/fuzz/triage.rs) compares sparq to each answer
and each reference to every other reference. Ties and local blank-node mappings
make it unsafe to infer the third comparison from the first two.

| Observation | Decision |
| --- | --- |
| All answering engines agree | Pass under the applicable comparison rule |
| One reference answers | Compare with that reference, including the existing reviewed departures |
| No reference answers | Count the missing comparison. An entirely unsupported run fails the coverage guard |
| References agree and sparq differs | Count a sparq mismatch and fail |
| References split and a class matches | Count the class. Require sparq to match the independently derived expected answer |
| References split without a matching class | Count an unreviewed split, print the full case and fail, even if sparq agrees with one side |
| A reference fails | Count the failure and fail the run regardless of any surviving comparison |

### 5.3 Reviewed classes

The [shared registry](../bench/differential-divergences.json) names the departing
engine, kind, shape, spec clause, reason, handling and available upstream evidence.
The [recognisers](../crates/sparq-bench/src/fuzz/review.rs) must match its query
classes one for one at startup. The UPDATE class remains with the UPDATE driver.
`SPARQ_FUZZ_DIVERGENCES` overrides the path for testing the same contract.

A recogniser checks a complete query shape and rebuilds two projected bags
from the input triples. It must explain every reference answer, including the
departing engine's exact alternative. It separately checks sparq's bindings.
Seed membership, a count alone or the number of engines on one side cannot
justify a class. A change in reference behaviour can therefore turn a split
into ordinary agreement or expose a new unreviewed split.

- Cross-family literal inequality covers Oxigraph's lenient operator mapping.
  The blank-node/IRI ambiguity is restricted to the engine named in that entry
  and remains inactive for these references.
- In Jena 5.2.0, a numeric filter can keep NaN as greater than a finite number.
  [SPARQL operator mapping](https://www.w3.org/TR/sparql11-query/#OperatorMapping)
  and [XPath numeric comparisons](https://www.w3.org/TR/2010/REC-xpath-functions-20101214/#comp.numeric)
  require false. The recogniser checks the other numeric rows as well.
  [Upstream report](https://github.com/apache/jena/issues/4235).
- [SPARQL REGEX](https://www.w3.org/TR/sparql11-query/#func-regex) permits omitted flags.
  Strict ARQ's [regex implementation](https://github.com/apache/jena/blob/jena-5.2.0/jena-arq/src/main/java/org/apache/jena/sparql/expr/RegexXerces.java#L31)
  dereferences absent flags. Only the generated anchored name range with matching
  input and a valid empty Jena table qualifies. A failed response always fails.

## 6. Nightly gate and replay

[The nightly workflow](../.github/workflows/differential.yml) runs on a schedule
and manual dispatch. The original Oxigraph matrix retains its category and storage
shards. A single additional job runs the 21 categories serially with both references,
using the same advancing daily start and a smaller per-category cap. It reuses the
SHACL workflow's pinned Java setup, Jena archive, checksum and cache. Each failed
category gets its own log and replay command. Later categories still run.

The summary keeps the original fields through `count_mismatch`, then appends
per-reference answers, unsupported cases and failures, agreement and reference
coverage, mismatches, splits, both review kinds, unreviewed splits, failures and
the new class counts. Coverage and verdicts overlap. For example, a reviewed
split with a wrong sparq answer increments both its class and `sparq_mismatch`.
A cardinality-only pass contributes to `agreed` and `skipped(row-choice)`, with
no contribution to `value_compared`.

Run a single case with Java 21 on `PATH` and `JENA_HOME` set to the unpacked distribution.

```sh
cargo run -p sparq-bench --features value-join --profile release-fast -- fuzz 650 1 typed --jena
```

Use the original category as well as the seed. `all` draws a category per seed.
Each seed starts at its own random place of the generator, so neighbouring seeds give
different queries. Only the seeds that `fuzz.yml` pins in `equality` and `filter`,
because they once found a fault, keep their first ones.
Omit `--jena` to reproduce an Oxigraph-only shard. The default tests use fake
processes. Run the real adapter test with
`cargo test --locked -p sparq-bench real_jena -- --ignored`.

## 7. Implementation record

| Node | Implementation |
| --- | --- |
| A | Engine-independent normalisation in `sparq-difftest` |
| B | Value comparisons in the query harness |
| C | Typed data, expressions, aggregates and multiple result forms |
| D | Graph and solution-table isomorphism |
| E | In-process Oxigraph and source-launched Jena behind `Oracle` |
| F | Pairwise classifier, registry validation and counted triage |
| G | Scheduled and manual two-reference differential job |

Related work includes the numeric ordering and lexical questions in sq-rikm7
and sq-rkzhr, and the [Solid differential design](./solid-acp-differential-oracle-design.md).
