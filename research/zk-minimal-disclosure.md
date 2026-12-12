# Checking disclosed SPARQL results

The Noir query method is research grade and externally unaudited. Acceptance
requires both a proof for the plan's statement and successful replay of its
disclosed checks. A standalone proof verifier only checks the former.

## Decision and commitment

Lowering starts from the verifier's stored query. It recognizes the outer
SELECT modifiers, lowers the algebra, then removes eligible bindings from the
end of the operator graph. The remaining graph is the input for circuit
backends. Its result schema lists the proved columns. The release schema lists
the answer columns in query order. Table bounds apply to the remaining graph,
including each intermediate table before projection and duplicate elimination.
Overflow is a capacity refusal. No step truncates a bag.

The new encoding version commits to the set rule, constant folding, ordered
column positions and directions, projection, and the sequence of binding
operators with their expression shapes. Unaffected plans keep the previous
encoding. Public parameter values and names come from the stored request. The
verifier recomputes folded values and derives the program and key from that
request. The presentation cannot select a rule, supply sort keys, or introduce
additional disclosed columns.

Both the native and Node verification paths use the same Rust
`Answer::encode_for_plan`. It checks the variable list, widths and capacity,
encodes RDF terms, replays the checks, and constructs the canonical circuit
table. Only then can proof verification and challenge consumption succeed.

## Projected terms and predicates

An alias, constant term or boolean expression can move when it belongs to a
contiguous sequence of final extensions before projection. Every operand must
be present in the input schema and released. The expression can use earlier
released extensions. The verifier recomputes them in dependency order from
proved cells and public parameters. It compares each supplied cell, including
its bound flag, with the independently derived value. The interpreter and
verifier use the same expression, arithmetic, error and effective boolean
value operations. Equality on released language-tagged strings compares RDF
identity, including the normalized language tag. Unequal strings produce a
bound false. A SPARQL error such as an unbound operand leaves that column
unbound. A comparison requiring unavailable keys or exceeding the supported
range returns a named refusal.

For each proved row these computations define a unique full row. Projection
back to the proved columns is a left inverse, so no two different base rows
can collapse into one full row. Conversely each released occurrence contributes
one occurrence to the proved table. This also covers a constant-only projection
where the proved row has no columns. A row count still matters.

Joins, filters, grouping, order keys, slices, captured contexts and reads of
other tables stop extraction. An extension whose inputs are hidden stays in
the circuit. This includes a boolean result that summarizes private comparisons.
The pass never publishes a new operand to make a computation movable.

## Sequence and multiset

For an unsliced outer ORDER BY on released variables the circuit binds the
canonical multiset including multiplicity. The verifier re-encodes the RDF
terms and uses the engine's shared `compare_terms` order. Literal families
have a fixed rank. Numeric ties in the floating-point view are compared
again with exact keys. Strings, language-tagged literals and IRIs use the
full lexical value, including any suffix beyond a shared prefix. Unsupported
literal types, mixed local and zoned datetimes and out-of-range keys produce
named refusals.

The verifier starts from canonical encoded row identities and stably sorts
from the last ORDER BY key to the first. DESC reverses the comparison of
that key alone. Only rows equal under every requested comparison retain the
canonical tie-break. The supplied sequence cannot influence this ordering.
Repeated identical rows are indistinguishable.

The verifier checks the entire sequence against that order and submits the
canonical bag to the proof verifier. Any different multiset changes the proved
table. Any observable permutation of that multiset fails the order check.
Unordered SELECT uses canonical term order. The interpreter stores canonical
cells and `Answer::release` orders the RDF result once full lexicals are available.

A LIMIT or OFFSET can hide rows that belong earlier in the requested order.
The pass does not cross a slice. Ordered windows, hidden sort keys and general
sort expressions retain named refusals. Admitted unordered slices retain
their complete circuit checks. ASK supplies only a boolean, so no row check
moves on account of its answer.

## DISTINCT and REDUCED

Internal duplicate elimination still runs in the circuit. Terminal DISTINCT
and REDUCED use set equality, choosing full duplicate elimination for REDUCED.
The gadget checks the canonical input and computes result-local blank labels
in first occurrence order. Repeated equal rows introduce no new labels.
The same conversion strips private value keys. For every active input row
there must be an equal active result row. For every active result row there
must be an equal active input row. Padding cannot witness either inclusion,
including for an all-unbound row. The public statement binds the entire
result with its length and metadata.

The verifier checks uniqueness by RDF term identity over the full released
rows. Together the inclusions and uniqueness require exactly one occurrence
of each projected binding. Deterministic extensions preserve the equivalence
classes. Sorting by released keys after this step preserves the specified
order because equal projected bindings have the same keys. A sliced set or
a set feeding another operator still needs the internal rule.

## FILTER, HAVING and value reads

A released age allows checking a kept row. It discloses nothing about rows
removed by the filter. An exact split would still have to bind the selection,
prove failure or error for every removed row, and check truth on every kept
row. The measured fixed-capacity variant needed the predicate and lexical
read constraints at every input position plus a selection witness. It cost
more gates, so ordinary FILTER remains two-sided. A hidden operand also
precludes verifier evaluation. HAVING can conceal entire groups and follows
the same rule. The existing expression logic retains error propagation,
including false dominating error in conjunction and true dominating error
in disjunction.

At effective boolean value positions the compiler evaluates predicates
with no variable or table inputs. A successful evaluation becomes a public
boolean parameter. An EXISTS test can read a table even without free
variables, so it stays in the circuit. The compiler also evaluates constant
subtrees inside mixed arithmetic comparisons using the same checked, scaled
arithmetic as the interpreter. Each constant occurrence has its own slot.
The folded number reuses one slot in its subtree, preserving every unrelated
operand and its index. The stored query binds the original constants and
determines the replacement. The plan commits to the remaining expression
tree. Errors and capacity refusals retain their evaluation path, including
private operands of boolean connectives.

Only surviving operators request circuit value reads. A removed boolean
extension needs no lexical key witness. Replay re-encodes disclosed RDF
lexicals using the suite encoder. Any remaining private consumer still
requires its own checked keys at its read site. The released statement
carries identity and RDF metadata with the value-key fields cleared.
