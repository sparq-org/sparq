# Absorption and dependency-directed backjumping in the ALCH tableau

This record extends [the L3 design](owl2-direct-semantics-scoping.md) §3
for #4725. The [tableau module](../crates/sparq-reason-dl/src/tableau.rs) gives the
full argument, including the optional transitive-role rule.

## Why the search abstained

The following GCIs have a model. Take two elements, let exactly one belong to
`B`, interpret `R` as the complete relation and take any interpretation of `A`.

```text
∃R.⊤          ⊑ ¬∀R.B
∀R.A          ⊑ ∃R.⊤
(∀R.⊤ ⊔ A)    ⊑ ∃R.B
```

Every element needs both a B successor and a non-B successor. When one
successor clashes, chronological search tries unrelated alternatives on
the other successors. Blocking bounds the depth of each branch but leaves
this product of alternatives intact. Each repeated expansion counts against
the same budget.

## Decisions

**Absorb named antecedents.** After desugaring, attach each `nnf(D)` in
`A ⊑ D` to the atom `A`. For a complex antecedent and a right side that
normalises to `¬A`, first rewrite `C ⊑ ¬A` as `A ⊑ nnf(¬C)`. Both require
`A^I ∩ C^I = ∅`. For example, `∃s.¬X ⊑ ¬Y` requires `∀s.X` only at members
of Y. Guessing that restriction elsewhere can force unnecessary witnesses.
Unfold all the atom's conclusions on positive membership,
even on blocked nodes. Both sides are closure seeds. Cycles terminate by
label deduplication. This preserves every model and suffices for the model
constructed from an open branch, where membership in A is exactly the
presence of A in the label. Applying this shortcut to an arbitrary left side
would be wrong. For instance `∀R.⊤` holds even where it never occurs in the
label. All the antecedents above still require internalisation.

**Propagate shared conclusions before choosing.** For each nonempty union
of named classes, intersect the arms' absorbed conclusion lists after
processing the entire TBox. If `X ⊑ D` and `Y ⊑ D`, membership in `X ⊔ Y`
already entails D. Waiting for a choice between X and Y would make a clash
on D depend on that choice. In a chain of such inclusions each retry could
repeat the rest of the chain. Instead the deterministic rule adds D with
the union's support, including any decisions needed to establish the union.
It adds only existing closure members and charges each new fact as usual.
The ordinary union rule still requires an arm in every accepting label.

**Order disjuncts after absorption.** A named class can unfold into an
expensive witness tree even when a different class would satisfy the
union at the root. Before the first atom with absorbed conclusions, try
later atoms with no conclusions in their original order, subject to one
check. For each internalised constraint mentioning `¬B`, promote B only
if the current label already contains an arm of that constraint free of B.
For example, choosing B at a node labelled T can force a witness through
`B ⊓ T ⊑ ∃R.C`. The reverse inclusion of `T ≡ A ⊔ B` gives
`(¬A ⊓ ¬B) ⊔ T`, which T already satisfies. A nested occurrence of B
inside an asserted arm does not count as independent satisfaction.

The other arms retain their relative order. The choice records the order
once, leaving the interned union unchanged for other nodes. Every permutation
preserves the disjunction, so the ordering check contributes no dependencies.
Each retry still uses the support for the remaining arms.

**Keep one proof per fact.** Associate each label entry with a sorted set of
live decision levels. Roots, asserted facts and edges start unconditionally.
An existential gives its support to the new node, incoming edge and filler.
Each generated node has exactly one incoming edge, so the node stores this
support once. A universal GCI inherits the node support. Unfolding and
conjunction copy support. Universal restrictions, including transitive
propagation, also need the edge support. Subrole tests use the fixed RBox.
A second proof of a known fact need not replace the first.

## What a jump proves

For any model of the input, interpret the roots as in the initial forest
(including the extra class witness when requested). For each existential
`E = ∃R.C`, fix a function `w_E` choosing a suitable successor of each element
satisfying E. Extend it arbitrarily elsewhere using the nonempty domain.
A generated node stands for the term `w_E(t)` where `t` denotes its parent.
The proof uses these terms only to interpret facts. Nodes may denote the
same element.

Each live decision assumes a disjunct at a particular term. In every such
expanded model satisfying the assumptions in a fact's support, the fact
holds. This follows by induction over additions using the rules above.
In particular, if the supported existential holds at `t`, its edge to
`w_E(t)` and its filler at that term hold by construction.

This last step covers **dynamic blocking**. Changing a choice can alter
either side of an ancestor subset test, or supply a witness earlier. A
different expansion order can therefore omit the clashing node. The
witness fact still follows in every expanded model of the retained
assumptions. Neither the absence of a witness nor failure of a subset test
is a logical premise. Blocking controls scheduling only. No cached blocking
answer, redirect or fact from a discarded branch enters the restored forest.

A clash refutes its support (the union for complementary literals). With
empty support it rules out every model. Otherwise restore the snapshot of
the highest level in the support. Later decisions cannot repair the
contradiction. The saved support entails the disjunction of the untried
arms including the failed one. Under the clash assumptions minus that
level, the failed arm is false. The union of these earlier supports
therefore entails the remaining disjunction. Repeat this argument for
each failure, taking the final arm as forced. Losing an earlier refutation
could turn a conditional clash into an unconditional one. Stack indices
are local to the active branch and are reused only after restoring the
snapshot and discharging the failed assumption.

## Restoring a branch

Independent ABox choices can all remain live until acceptance. Each
choice records the node count, edge count and position in an undo log.
New nodes and edges append to the forest. A concept added to a node
present at the latest live choice goes into the log exactly once, on
first insertion. All such nodes already carry every internalised GCI
because deterministic saturation precedes each choice.

On a jump, remove the logged entries since the target choice, then drop
the appended nodes and edges. This also undoes changes made under skipped
choices. A node added after the most recent choice needs no log entries
until a later choice saves it. Every earlier snapshot discards that node
entirely. The work counters remain cumulative.

## Bounds and checks

Only concept keys count toward subset blocking. Dependencies introduce
no expansion rules. Each retry consumes an alternative in the original
finite search tree. Counters live outside the snapshots and exhaustion
still yields `Unknown`. Acceptance still requires full saturation and
the model construction in §5 of the module docs.

[Tableau regressions](../crates/sparq-reason-dl/tests/tableau.rs) exercise
the example, cyclic triggers, an edge-dependent clash, a forced arm that
needs an earlier refutation, and a retry that changes blocking. The
[finite-model oracle](../crates/sparq-reason-dl/tests/tableau_crosscheck.rs)
can refute an erroneous unsatisfiability verdict by exhibiting a model.
Failure to find a small model gives no converse guarantee.
