# Round 2: nine arms, 34 questions, exact scoring

Does an upper ontology help an agent that asks our knowledge graph? [`PLAN.md`](PLAN.md) has the arms, the rules and the verdicts, fixed before any run. There is no result for this part yet: the sessions need a model. The [second part](#link-prediction) has one.

```sh
python3 bench/fo-km/round2/round2.py check                         # seconds, no model
python3 bench/fo-km/round2/round2.py prepare RUN                   # right answers and 306 briefs
# run one fresh session for each line of RUN/sessions.jsonl
python3 bench/fo-km/round2/round2.py collect RUN TRANSCRIPTS       # answers and tokens
python3 bench/fo-km/round2/round2.py score RUN                     # table and verdicts
```

`check` builds `pkg-query` and compares, for each arm and question, the answer in the arm's own terms with the right answer. It also makes sure that no question uses a class name of an arm, and that an arm's classes come from its overlay and not from the graph we ship.

`answers.jsonl` has one line for each session: `{"arm": "gist", "task": "th01", "answer": 12, "tokens": 45000}`. `collect` writes it from the transcripts, with the token count of [`analyze.py`](../analyze.py). Without transcripts, write it by hand; `tokens` may be left out.

To publish a run, add `RUN` with `gold.json` and `answers.jsonl` next to this file, and the table to a `RESULTS.md`.

## Link prediction

Does an upper ontology help a program that learns from the graph? The second part of the plan hides triples of our knowledge graph and lets a small model predict them, with each of the eight ontologies and without one.

**No ontology helps.** With each of them the model does a little worse than with our own classes alone, and for schema.org the loss is more than chance. The disjoint classes of five of them remove about half of the candidates or more from the rankings. That hardly changes the result, because a model that has seen wrong answers of every type already ranks them low. Declaring our own classes disjoint does no harm, but its gain is too small to count and may be chance. So the graph keeps the vocabularies it has (K3).

This holds for one graph, one kind of model (ComplEx) and our placements of the classes. A larger graph with deeper classes may give another result.

```sh
python3 bench/fo-km/round2/links.py score bench/fo-km/round2/links/run.jsonl   # the table of the published run
python3 bench/fo-km/round2/links.py run FILE                                   # a new run, minutes, no model sessions
```

[`links.toml`](links.toml) defines the graph, and [`links/`](links) has the placements, the axioms and the published run. A run describes the repository as it is, so a later one has a slightly different graph.
