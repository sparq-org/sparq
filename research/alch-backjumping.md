# Dependency-directed backjumping in the ALCH tableau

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

**Keep every GCI in the search.** Internalise `C ⊑ D` as
`nnf(¬C) ⊔ nnf(D)` and try its disjuncts from left to right, just as for
other unions. This includes both directions of equivalences, disjointness
after desugaring, and domain and range axioms. None of the three GCIs in
the example has a named left side. Absorbing other axioms into named-class
triggers changes which branches fit a fixed budget. For instance, trying
`¬X` first for `X ⊑ ∃s.X` can avoid a recursive witness search when a later
union permits an alternative to X. Keeping the original order separates
the effect of backjumping from changes to that first path.

**Keep one proof per fact.** Associate each label entry with a sorted set of
live decision levels. Roots, asserted facts and edges start unconditionally.
An existential gives its support to the new node, incoming edge and filler.
Each generated node has exactly one incoming edge, so the node stores this
support once. A universal GCI inherits the node support. Each conjunct
inherits its conjunction's support. Universal restrictions, including transitive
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

A label is a sorted vector of concept ids. A singleton assertion initially
needs one slot. When expanding a conjunction, reserve space for its members
on the first missing conjunct. A separate table keyed by concept id holds
only nonempty supports. Its absence means every fact at the node is
unconditional. Inserting an id never changes the keys of existing proofs.
Once the closure is interned the expression trees can be released, since
expansion uses only the concept ids and their shapes.

Independent ABox choices can all remain live until acceptance. Each
choice records the node count, edge count and position in an undo log.
New nodes and edges append to the forest. A concept added to a node
present at the latest live choice goes into the log exactly once, on
first insertion. All such nodes already carry every internalised GCI
because deterministic saturation precedes each choice.

On a jump, remove the logged ids and their supports since the target choice, then drop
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
the example, negative superclasses, shared superclass chains, domain
restrictions, an edge-dependent clash, a forced arm that needs an earlier
refutation, and a retry that changes blocking. The
[finite-model oracle](../crates/sparq-reason-dl/tests/tableau_crosscheck.rs)
can refute an erroneous unsatisfiability verdict by exhibiting a model.
Failure to find a small model gives no converse guarantee.
