# Round 2: nine arms, 34 questions, exact scoring

Does an upper ontology help an agent that asks our knowledge graph? [`PLAN.md`](PLAN.md) has the arms, the rules and the verdicts, fixed before any run. [`RESULTS.md`](RESULTS.md) has the result: none of the eight does.

```sh
python3 bench/fo-km/round2/round2.py check                         # seconds, no model
python3 bench/fo-km/round2/round2.py prepare RUN                   # right answers and 306 briefs
# run one fresh session for each line of RUN/sessions.jsonl
python3 bench/fo-km/round2/round2.py collect RUN TRANSCRIPTS       # answers and tokens
python3 bench/fo-km/round2/round2.py score RUN                     # table and verdicts
```

`check` builds `pkg-query` and compares, for each arm and question, the answer in the arm's own terms with the right answer. It also makes sure that no question uses a class name of an arm, and that an arm's classes come from its overlay and not from the graph we ship.

`answers.jsonl` has one line for each session: `{"arm": "gist", "task": "th01", "answer": 12, "tokens": 45000}`. `collect` writes it from the transcripts, with the token count of [`analyze.py`](../analyze.py). Without transcripts, write it by hand; `tokens` may be left out.

To publish a run, add `RUN` with `gold.json` and `answers.jsonl` next to this file, and the table to `RESULTS.md`. A test compares the two. A changed question, overlay or plan needs a new run: `score` refuses the old one.
