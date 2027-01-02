# Round 2: results

**No upper ontology made an agent better at answering questions about our knowledge graph.** By rule K1 of the [plan](PLAN.md) the graph keeps the vocabularies it has. The lead that schema.org had in round 1 did not come back: here it has the most wrong answers.

The run also has a limit. Without an ontology the sessions were already right wherever the question was clear, so there was almost nothing to gain. It shows that a small model needs no upper ontology for questions of this kind. It does not show that one can't help with harder questions.

One run, 2026-12-30: 306 sessions of the same small model, one for each of nine arms and 34 questions. The data is in [`run-2026-12-30/`](run-2026-12-30/), and `python3 bench/fo-km/round2/round2.py score bench/fo-km/round2/run-2026-12-30` prints this again:

| Ontology | Right | CC | ER | TH | No answer | Against none | 95 % interval | p | Better |
|---|---|---|---|---|---|---|---|---|---|
| none | 0.94 | 1.00 | 0.83 | 1.00 | 0 |  |  |  |  |
| PROTON | 0.91 | 1.00 | 0.75 | 1.00 | 0 | -0.03 | -0.09 to +0.00 | 1.000 | no |
| BFO | 0.91 | 0.92 | 0.83 | 1.00 | 0 | -0.03 | -0.09 to +0.00 | 1.000 | no |
| gUFO | 0.91 | 1.00 | 0.75 | 1.00 | 0 | -0.03 | -0.09 to +0.00 | 1.000 | no |
| GFO | 0.88 | 0.92 | 0.83 | 0.90 | 0 | -0.06 | -0.18 to +0.06 | 1.000 | no |
| DOLCE-DUL | 0.94 | 1.00 | 0.83 | 1.00 | 0 | +0.00 | +0.00 to +0.00 | 1.000 | no |
| gist | 0.91 | 1.00 | 0.75 | 1.00 | 0 | -0.03 | -0.09 to +0.00 | 1.000 | no |
| schema.org | 0.76 | 0.50 | 0.83 | 1.00 | 0 | -0.18 | -0.32 to -0.06 | 0.250 | no |
| SUMO | 0.88 | 0.92 | 0.75 | 1.00 | 0 | -0.06 | -0.15 to +0.00 | 1.000 | no |

```text
Better than gUFO: none.
No verdict on tokens: at least one session has no count.
K1: neither schema.org nor gist helps. Keep the graph as we ship it.
K2: gist keeps up with schema.org (gap +0.15, interval +0.00 to +0.29).
```

TH are the questions that need only the class tree, ER those that need a property as well, and CC those that relate two sides of the tree. The p-values are after Holm's correction.

## What this can show and what not

- **"Better" was out of reach.** The arm without an ontology has 32 of 34 right. An ontology could gain at most 0.06, and the plan counts nothing below 0.10. That was not known before the run. A later round needs questions that the graph alone does not make easy.
- **A small loss is not ruled out.** For PROTON, BFO, gUFO, gist, SUMO and GFO the interval reaches from no difference, or a small gain for GFO, down to a loss of 0.09 to 0.18.
- **schema.org is a warning and not a verdict.** It lost six questions that the graph alone got right, and won none. Its interval is below zero, but p is 0.031 before the correction for eight ontologies and 0.250 after it.
- **It is one model and one graph**, with one session for each pair. How much the answers of a second run would differ is not known.

## Where the sessions went wrong

This was looked at after scoring, and changes no verdict.

- **er07, wrong in all nine arms.** "How many entries of any kind have a title?" All sessions count 1,334. The expected answer is 1,333, because it leaves out the list of topics, which has a title too but belongs to none of the four classes. The sessions read the question better than its author.
- **er03, wrong in eight arms.** "How many entries have one of these two states?" meant any value of two properties. The sessions took it as the two values "in progress" and "explored". The question is not clear.
- These two questions are all that the arm without an ontology got wrong. Without them it has 32 of 32, and no verdict changes.
- **er09, wrong in five arms.** The sessions compared a status with the text "Closed". It is an IRI, so the filter removed nothing.
- **schema.org and "pieces of work".** Four of its six lost questions ask about pieces of work that refer to a text, and the sessions looked for them in `schema:CreativeWork`, which holds the texts. The plan keeps class names out of the questions, but the word "work" was enough. So part of this loss comes from the wording of the questions. It also shows how an ontology does harm: by a class name that sounds like the question and means something else.

## How it was run

The plan was fixed before, and its checksum is in `gold.json`. The run differs from its text in these points:

- **Answers and tokens.** The sessions wrote their last line into a file, which a program read. Their transcripts were not at hand, so there is no token count and no verdict on tokens.
- **Tools.** The sessions had more tools than `pkg-query`, and were told to use nothing else for the answer. A log of every query and the access times of the repository's files show that they kept to it: each query used the overlay of the session's own arm, and no session read another source for its answer.
- **Three versions of the start text.** Two of the first 32 sessions sent a stray message to another session. From session 33 on the text said which two tools to use and to send no messages, and for the last 18 it ruled out one more group of tools. It never said anything about the question or the graph. The order was shuffled, so this falls on all arms alike. The first 32 sessions have 27 right answers, the other 274 have 247.
- **No session was repeated**, and none ended without an answer. Some queries asked for too much and were stopped. Those sessions went on with another query.
- **A few answers were visible** to whoever started the sessions before the run was over. None was compared with the right one until all 306 were in.
