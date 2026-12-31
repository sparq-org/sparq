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

Metric 1 can't see what an ontology does for a program that learns from the graph. For that, the [KGE harness](../../../crates/sparq-vectors/src/eval.rs) hides a part of the triples and measures how high a trained model ranks them among all others (filtered MRR). `links.py` runs it, with the numbers from this block:

```toml
seeds = 20                    # each has its own split, start values and negative samples
tuning_seeds = 4              # others, for the choice of the settings
dim = 128                     # the size of the vectors
epochs = 50
l2 = [0.0001, 0.001, 0.003]   # each arm takes the best one
gain = 0.01                   # smallest difference in MRR that counts
alpha = 0.05                  # after Holm's correction over the eight ontologies
```

- **Graph.** Our own, with the tree of crates, features and conformance suites that `ingest_pkg.py --tree` reads from the repository. The usual test graphs (FB15k-237, WN18RR) have no classes that an ontology could place, and the synthetic graphs of the harness don't count. [`links.toml`](links.toml) names the nine classes and the relations. Our graph uses some properties between several pairs of classes. Each pair is a relation of its own here, which gives all 16 a domain and a range.
- **Left out.** Relations that are the inverse or a copy of another one, as FB15k-237 did for FB15k, and properties whose few values are only a label, such as the status of a task.
- **Arms.** The same nine. An arm is the graph plus its overlay plus the file with the same name in [`links/`](links). That file places the four classes that the questions don't use, and has the axioms of the ontology that make two of the used classes disjoint.
- **Control.** A tenth arm has no ontology. It declares our own classes disjoint, which takes 21 axioms.
- **What an ontology can add.** Entailed types, which reach the model as training triples, and disjoint classes, which remove impossible candidates from the ranking. PROTON, gist and schema.org have no disjoint classes among those used here, so they can only do the first. The table shows the MRR without the second as well.
- **Baseline.** The graph's own classes, with the same closure. Compared with no types at all, any ontology would look good.
- **One test for all arms.** The asserted triples are split first. Only the training part is closed, and only asserted entities are ranked. If the closure came first, a hidden triple would leave traces in the training data: its inverse, or the types that a domain and a range give its two ends. The domain and range for the negative samples come from the graph's own classes in every arm. With the classes of an overlay everything would fit everywhere, because they share a root.
- **Settings.** Each arm gets those that do best for it on the validation part: negative samples of the right type or of any type, and one of the `l2` values. This matters: with samples of the right type only, a model never learns that a crate can't be part of a task, and an arm that removes such candidates would win against a baseline that nobody would use. The other settings were fixed with the baseline alone, before any other arm ran.
- **Verdict.** The paired difference in MRR for each seed. An ontology helps if the mean difference is at least `gain`, and p is below `alpha`. The test is the corrected resampled t-test of Nadeau and Bengio, since the splits of one graph overlap and an ordinary t-test would find a difference in anything with enough seeds.
- **K3.** If no ontology helps, or none that helps is also better than the control by the same rule, the rich ontologies have no use on that side either. In the second case the graph should declare its own classes disjoint.
