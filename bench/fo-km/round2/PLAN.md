# Plan for round 2

This file is fixed before any session runs. `round2.py` reads its numbers from the block below, and refuses to score a run when this file, an overlay or a question has changed since the run was prepared.

```toml
seed = 20261230
min_tasks = 30        # fewer questions give no verdict
margin = 0.10         # smallest difference in right answers that counts
alpha = 0.05          # after Holm's correction over the eight ontologies
token_saving = 0.20   # smallest saving of input tokens that counts
resamples = 10000     # for the bootstrap intervals
```

## Question

Round 1 compared three ontologies with none, on 16 questions. schema.org did best and gUFO did worse than none. Two things were missing: ontologies of other sizes and kinds, and enough questions for a verdict. The [design record](../../../research/foundational-ontology-km-benchmark.md) asks for at least 30.

Round 2 asks the same thing again: does an agent answer more questions about our knowledge graph when its classes stand under an upper ontology, and which one?

## Arms

Nine: no ontology, PROTON, BFO, gUFO, GFO, DOLCE-DUL, gist, schema.org and SUMO. [`arms.toml`](arms.toml) has their sizes and terms, and each overlay says where its axioms come from. An overlay has only the few axioms that place our four classes, also for SUMO, so the size of an ontology shows in what a model knows about it and not in what it has to read.

The mappings are choices. BFO and GFO can't tell a finding, a source and a technique apart. That is part of what is measured.

## Questions

34, in [`tasks.toml`](tasks.toml): 10 need only the class tree, 12 need a property as well, and 12 relate two sides of the tree. They differ from round 1 in three ways.

- **No question uses a class name of any arm.** Round 1 asked about "claims" and "documents", and schema.org has the classes `Claim` and `DigitalDocument`. That may be part of why it won.
- **The right answers are computed** from the graph's own classes when a run is prepared. Those of round 1 were written down, and the graph has moved on.
- **An answer is right or wrong.** It is a number, a list of names or a few counts, and it has to match exactly. Round 1 gave part marks to free text.

## Run

One fresh session of the same small model for each pair of arm and question, 306 in all, in shuffled order. Every session gets the brief that `round2.py prepare` writes, and only the `pkg-query` tool. A session that breaks off is run again. One that ends without an answer is not: it counts as wrong, whether or not the arm has the terms for the question.

## Verdicts

All comparisons are paired by question. The p-value is that of the exact signed-rank test, which for right and wrong is the sign test. The interval is a 95 % bootstrap interval of the mean difference.

| Name | Rule |
|---|---|
| Better | The arm has at least `margin` more right answers than no ontology, the interval is above zero, and p is below `alpha`. The same against gUFO is reported next to it. |
| Fewer tokens | The median saving of effective input tokens against no ontology is at least `token_saving`, its interval is above zero, and p is below `alpha`. |
| K1 | If neither schema.org nor gist is better than no ontology, the graph keeps the vocabularies it has. |
| K2 | gist stays a candidate only if the interval of its difference to schema.org lies above minus `margin`. |

If no arm is better, the result is "no upper ontology helps an agent on this graph". That is the expected result, and it is a result.

## The second measure: link prediction

Metric 1 can't see what an ontology does for a program that learns from the graph. For that, the [KGE harness](../../../crates/sparq-vectors/src/eval.rs) hides triples and measures how well a trained model finds them again (filtered MRR). Its design for the wider set:

- **Data.** A real graph with typed entities, at least ten relations with a declared domain and range, and few enough top classes to place by hand under each ontology. The synthetic graphs of the harness don't count.
- **Arms.** The same nine. An arm is the graph plus an overlay for the graph's classes, with the ontology's subclass and disjointness axioms.
- **What an ontology can add.** Entailed types, which reach the model as training triples and as better negative samples, and disjoint classes, which remove impossible candidates from the ranking. An ontology whose fragment has no disjointness axiom can't do the second.
- **Baseline.** The graph's own classes with the same closure and the same negative samples. Compared with no types at all, any ontology would look good.
- **One test set for all arms.** Split the asserted triples first, take the closure of the training part only, and rank only the asserted entities. If the closure comes first, a hidden triple leaves traces in the training data: its inverse, or the types that a domain and a range give its two ends.
- **Relations that are the inverse of another one** are left out, as FB15k-237 did for FB15k.
- **Verdict.** ComplEx, at least ten seeds, the paired difference in MRR for each seed. An ontology helps if the mean difference is more than two standard errors above zero, with Holm's correction over the eight ontologies. Otherwise the rich ontologies have no use on that side either (K3).
