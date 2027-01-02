# EXISTS with MINUS solution domains

<!-- Scoped shared engine correction; broader correlation is unfinished. -->

For EXISTS/NOT EXISTS bodies composed of BGP, Join, UNION, FILTER, MINUS and
also of paths, BIND, VALUES, GRAPH, SERVICE and supported projected sets,
the engine applies captured IRI/literal bindings before MINUS observes the child
solution domains. It checks exact RDF term identity and removes the captured
columns. Thus, given `ex:a ex:p 1`, this query retains `ex:a`:

```sparql
PREFIX ex: <http://example.org/>
SELECT ?s { ?s ex:p ?n
  FILTER EXISTS { ?s ex:p ?m MINUS { ?s ex:p ?z } }
}
```

After replacing `?s` by its IRI, the remaining `?m` and `?z` domains are disjoint.
This follows the published [2013 substitution](https://www.w3.org/TR/2013/REC-sparql11-query-20130321/#defn_substitute)
and [MINUS](https://www.w3.org/TR/2013/REC-sparql11-query-20130321/#defn_algMinus)
definitions. The [EXISTS community report](https://w3c.github.io/sparql-exists/docs/sparql-exists.html)
explicitly identifies the resulting domain change as Issue 4. Its alternative
binding-injection proposal changes this result; it is not silently selected here.
The retained [differential fixtures](../../crates/sparq-engine/tests/fixtures/exists_minus_differential.json)
record that PyOxigraph 0.5.11 returns no mapping for this discriminator, so interoperability
with that implementation does not establish agreement with this selected rule.

Only bound outer cells are substituted. Unbound cells retain variable domains;
uncaptured shared variables still allow MINUS to remove compatible solutions.
A variable occurring only in the right branch is constrained there before
subtraction. Duplicate outer mappings and zero-column inner mappings retain their
multiplicity. Reused integer literals are compared as RDF terms, not by numeric
value (for example, `10` and `"010"^^xsd:integer` differ as terms).

Correlated bodies containing a subquery projection or OPTIONAL also constrain
their inputs before those operators run. Captured terms remain available to expressions, including
OPTIONAL conditions, while their substituted columns are absent from the
solution domain that operators such as MINUS inspect. A dependent nested EXISTS
or NOT EXISTS inherits this substitution, including when a MINUS operand reads
a named graph. This rule also applies to MINUS before a FILTER or BIND whose
nested test contains the projection or OPTIONAL. If the outer row leaves a
variable unbound, an inner match can bind it for a deeper test. The engine can
stop at the first solution of an independent body and still apply substitution
in a dependent nested test. EXISTS inside GRAPH uses that active named graph.

A `SELECT DISTINCT` subquery can act as a relation when it exposes its captured
inputs as always-bound columns, as in the GeoSPARQL topology rewrite. The
engine evaluates an eligible relation used directly as a MINUS operand with
its own local BOUND tests and applies the captures to its endpoints before
subtraction. In ordinary EXISTS projections, BOUND can read a hidden outer
variable even under DISTINCT, with or without OFFSET 0. Hidden term reads,
OPTIONAL and paths that can match zero edges require substitution before
projection. An EXISTS filter over the empty BGP supplies a zero-column test
and evaluates its own correlation.

The definition gives some groups no meaning, because a term can't stand in the place of the
variable: a captured blank node in a pattern, also inside a triple term, and `BOUND(?s)`,
`BIND(1 AS ?s)` and `VALUES ?s` for a captured `?s`. Without a projection or OPTIONAL, the
engine evaluates such a group alone and then compares the captured values with its
solutions. The proof evaluator has its own supported profile.

The current implementation evaluates such a body per correlated outer row,
checks materialized intermediate widths/rows against the query budget, then
restricts captured values and projects their columns before parent operators run.
It can scan and allocate more than a future constant-substituted plan; capacity
errors remain errors rather than a false EXISTS result. Ordinary operators incur
one local mode check, and the unchanged positive-pattern/SIP branches retain their
existing behavior. No latency or performance-neutrality claim is made. Constant
scan pushdown and reuse across equal outer bindings remain optimization work.
