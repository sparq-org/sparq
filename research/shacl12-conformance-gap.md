# SHACL 1.2 conformance at the December 2026 suite pin

Every ratchet, SPARQL-RL included, uses `w3c/data-shapes` commit
`81ce3541fe862689146945a6b65abb50f60f2b00` (2026-12-22), fetched by
[`fetch-shacl-tests.sh`](../crates/sparq-shacl/fetch-shacl-tests.sh).
The proposed entries under `tests/ui` have no runner: they test the separate
SHACL 1.2 UI specification, which sparq does not implement.
Addresses #7326.

## Measured ratchets

| Runner | Default: pass / fail / skip | `shacl-af`: pass / fail / skip | Earlier pass floor |
| --- | ---: | ---: | ---: |
| `w3c_core` (SHACL 1.0) | 98 / 0 / 0 | 98 / 0 / 0 | 98 |
| `w3c_core_full_shacl12` | 173 / 0 / 0 | 173 / 0 / 0 | 162 |
| `w3c_core_shacl12` (Core node subset) | 55 / 0 / 0 | 55 / 0 / 0 | 44 / 45 |
| `w3c_sparql_shacl12` | 100 / 0 / 0 | 100 / 0 / 0 | 98 |
| `w3c_node_expr_constraints` | feature disabled | 8 / 0 / 0 | 2 |
| `w3c_node_expr` | 272 / 4 / 8 | 272 / 4 / 8 | 123 |
| `w3c_inference_rules_shacl12` | 0 / 0 / 48 | 48 / 0 / 0 | 47 |
| `w3c_sparql_rl_shacl12` | 0 / 394 / 0 | 0 / 394 / 0 | 339 of 342 with `sparql-rl` |
| `w3c_sparql` (SHACL 1.0 pre-binding subset) | 14 / 0 / 0 | 14 / 0 / 0 | 14 |

Pass floors equal the measured counts above; no pass floor was lowered.
The node-expression runner allows four named failures and requires each to give
the recorded result. The inference-rules ceiling is zero in both feature states.
With `sparql-rl` enabled (alone or with `shacl-af`), SPARQL-RL records
394 / 0 / 0. Its runner pins the exact counts of each manifest, and the count of
failures without the feature. All other runners have a failure ceiling of zero.
The inference runner additionally pins its manifest total and skip ceiling.
Feature-disabled inference entries emit failed EARL assertions. The
node-expression runner's eight skips are validation entries handled by the
separate constraint runner and omitted from evaluation EARL assertions. Every
evaluation entry is attempted with and without `shacl-af`. The table's feature
columns leave `sparql-rl` disabled; enabling it changes the SPARQL-RL row to
394 / 0 / 0 in either column.

## Closed Core and SPARQL gaps

Core now handles list-valued `sh:rootClass` disjunctively, emits one
`sh:uniqueValuesFor` result per offending value node without `sh:value`, unions
path values with computed/constant `sh:values`, and uses `sh:defaultValue` only
when that union is empty. `shnex:pathValues` with an IRI gives the same union for a
focus node of the property shape (`src/derived.rs`). Not followed on the way to such
focus nodes are `sh:reifierShape`, `sh:nodeByExpression` and shapes that only an
expression or `sh:targetWhere` checks. Both term and dictionary-id node-kind checks support
`sh:TripleTerm`. `sh:reifierShape` emits one result per nonconforming reifier.
`sh:condition` gates validation of the focus node on node and property shapes.
It checks shape-class superclasses, applies the validation's severity threshold,
and propagates processing failures from condition shapes.

SHACL-SPARQL pre-binding reaches OPTIONAL branches, EXISTS graph patterns and
subqueries while preserving their projections. Nested solution modifiers are
executed separately for each focus. Blank nodes retain their identity through
an internal term-valued extension function; ground triple terms use algebraic
VALUES terms. Local VALUES and subqueries that hide a pre-bound variable are
admitted under SHACL 1.2. MINUS, SERVICE, VALUES mentioning a potentially
pre-bound variable, and AS rebinding one are rejected. This holds for constraints,
validators, targets, node expressions and `sh:SPARQLRule` queries. Validators read
`$currentShape` and `$shapesGraph`, and a target query reads its shape as `$this`.

The explicit `validate_strict_shacl10` entry point retains the SHACL 1.0
Appendix A admission rules. Its suite therefore still checks the legacy
expected-rejection entries against that version's rules.

Prefix lookup includes default declaration owners, inverse `owl:versionIRI`
and transitive `owl:imports`. Query messages precede validator/constraint,
component and shape messages; language tags and template substitution are
preserved. A solution binding `failure` to boolean true produces a strict
processing failure instead of a validation result. SPARQL-valued deactivation
and defaults use the original focus. Custom SPARQL functions evaluate
`sh:ListParameterExpressionFunction` bodies containing argument access, count,
instance lookup, SELECT or SPARQL expressions, and require exactly one output.

Expression constraints keep the shape's original focus and bind the current
value node in the `value` scope variable (`expression-002`).

All entries requested by the Core/SPARQL brief pass at this pin. No requested
entry is left failing because of a test/spec divergence.

## Node-expression evaluation

The shared evaluator in `node_expr.rs` / `func.rs` now handles all expression
forms exercised at the pin: named operators, SPARQL function forms, SELECT and
SPARQL expressions, custom named/list-parameter bodies, argument access,
conformance checks and constant triple terms. Ordering and extrema use the shared
SPARQL total-order algorithm with exact numeric and temporal observations.
It preserves evaluation failures
through nesting, with SPARQL error handling for functions such as `coalesce`
and `if`. Named argument expressions use an empty scope when accessed; list
arguments use the caller's scope before entering the body. SPARQL callbacks use
this same evaluator and the validation-scoped registry/dataset.
`sparql:encode-for-uri` and `sparql:encode` evaluate through `ENCODE_FOR_URI`.

`w3c_node_expr` has no unsupported evaluation entries. Four entries in
`node-expr/shnex-sparql` remain failing because the harness compares RDF terms,
including literal lexical forms:

| Entry | Expected decimal lexical | Actual decimal lexical |
| --- | --- | --- |
| `ceil-example` | `4.0` | `4` |
| `floor-example` | `3.0` | `3` |
| `round-example` | `4.0` | `4` |
| `seconds-example` | `00` | `0` |

The pinned Node Expressions spec, “Evaluation of SPARQL Function Expressions”,
requires the corresponding SPARQL function semantics. These results have the
required `xsd:decimal` datatype and value, and the SPARQL definitions fix only
the value. The W3C sources disagree about the spelling:

- The approved SPARQL tests (`w3c/rdf-tests`, `sparql11/functions`) expect
  `CEIL(2.5)` = `"3"`, `FLOOR(2.5)` = `"2"`, `ROUND(2.5)` = `"3"` and
  `SECONDS` = `"0"` for zero seconds, all `xsd:decimal`. sparq passes them.
- The SPARQL Query function examples write `CEIL(10.5)` as `11.0`, as these
  SHACL entries do. The examples do not define a lexical mapping.
- XSD 1.1 writes an integral decimal without a point in canonical form. That is
  not sparq's reason: its decimal arithmetic writes `42.0`.

With term comparison no single spelling can pass both suites, so sparq keeps the
one that the approved SPARQL tests require. `EXPECTED_FAILURES` in
`w3c_node_expr.rs` lists the four entries with both spellings. Another failure, a
different result or an entry that starts to pass is an error. The runner does not
normalize literals to hide the differences, and EARL reports the entries as failed.

Per-folder evaluation counts are `custom` 22 passed, `shnex` 142 passed, and
`shnex-sparql` 108 passed / 4 failed. The API is available in both feature states;
rule execution and expression constraints retain their `shacl-af` feature gate.

## Inference rules and SPARQL-RL

The separate `rules12::apply_rules` API implements the pinned SHACL 1.2
execution model behind `shacl-af`; the existing SHACL-AF APIs retain their
behavior. Rules are selected by identity, with global rules and the union of
shape targets, and scheduled by exact decimal layer/order values. Run-once
rules execute before iterating rules; equal-order rules read one snapshot.
Each layer settles before advancing. Explicit rule sets follow transitive
`sh:includesRuleSet`. Unsupported processors on any rule or rule set in the
shapes graph produce a failure before selection or deactivation, including
requirements inherited from included sets.

SPARQL rule templates bind required/optional parameters through the shared
algebraic pre-binding machinery. SPARQL rules and templates expose the asserted
triples in `GRAPH <urn:graph:base>`. Triple-rule operands default to the focus
node. They and the derived values use the shared node-expression evaluator, and
its failures are failures of the rule set, including path-focus cardinality
failures and a use of the focus node in a global rule. Custom expression
functions called from rule queries reuse the same evaluator. Conditions include shape-class superclasses.
Expected derived values are frozen at layer entry and removed unless a rule
also infers them, together with their annotations. Temporary triples and their annotations are removed after
all layers. Declared rule entailments run before validation; strict validation
returns rule failures through its existing failure channel.

The inference runner visits all 48 manifest entries. All 42 entries in the top
folder and all six `rdfs/` entries pass. Without `shacl-af`, all 48 entries skip
locally and emit failures to EARL. Inferred graphs are compared by complete RDF
graph isomorphism, including shared blank-node identity and nested triple terms.
The folder's validation entries expect empty reports; the runner checks both
conformance and absence of results. Expected failures require a production error.

There are no identified spec/test divergences in the inference entries.
Unknown processors on unselected rule sets are processing failures. The engine
now emits the decimal spelling (`6.56168`) required by
`SPARQLRuleTemplate-example-Multiply`; its prior allowance is removed and the
inference pass floor is 48, with zero failures.

SPARQL-RL has separate syntax, well-formedness, dependency
stratification and inference stages behind the default-off `sparql-rl` feature.
Its six manifests list 394 entries: `eval` 66, `eval2` 4, `examples` 5,
`stratification` 21, `syntax` 212 and `wellformed` 86. With the feature enabled
all of them pass. Without it, all 394 remain failures. Unlisted evaluation
resource descriptions do not add manifest entries. Stage-specific negative tests
require that stage's rejection, not resource exhaustion or an unrelated syntax
error. At report time, the rule runner follows the selected revision's full
manifest.

`wellformed-group-04`, `wellformed-group-09` and `eval-group-09` failed at the
earlier November revision. They reused variable names that the inUse conditions
(upstream GH-690) exclude. Upstream then gave the fixtures distinct names
(GH-1444), which confirms the reading that sparq implements. The same upstream
interval renamed `WHERE DATA` and `NOT DATA` to `WHERE GROUND` and `NOT GROUND`
and added the localized blank nodes condition; sparq follows both. The
architecture and type census are in [sparql-rl.md](sparql-rl.md).

## Reproduction

With the pinned suite already present, run each `tests/w3c*.rs` runner with
`cargo test -p sparq-shacl --test <runner> -- --nocapture`, then repeat with
`--features shacl-af`; SPARQL-RL additionally requires `--features sparql-rl` or
`--features shacl-af,sparql-rl`. The behavioral guards are in
[`shacl12_core_sparql.rs`](../crates/sparq-shacl/tests/shacl12_core_sparql.rs),
[`shacl12_node_expr.rs`](../crates/sparq-shacl/tests/shacl12_node_expr.rs),
[`shacl12_rules.rs`](../crates/sparq-shacl/tests/shacl12_rules.rs) and
[`sparql_rl_eval.rs`](../crates/sparq-shacl/tests/sparql_rl_eval.rs).
Generate reports without fetching an already-present pin using:

```sh
SHACL_TESTS_PIN=81ce3541fe862689146945a6b65abb50f60f2b00 \
  crates/sparq-shacl/earl-report.sh /tmp/shacl-earl
```

The Core and SHACL-SPARQL sections of that SHACL 1.2 report contain 173 and
100 passed assertions, respectively, with zero failures. Inference rules contribute
48 passed assertions and SPARQL-RL 394. Node-expression evaluation has 272 passes
and four failures; its separate constraint runner contributes eight passes.
