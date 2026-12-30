# Facts for a question: does the context hold the answer?

Measures [`sparq-rag`](../../crates/sparq-rag/README.md) without a language model. A model can only
answer from what it gets, so the suite looks at the context itself.

```sh
pip install wordllama==0.4.0.post1 tokenizers==0.21.4   # optional, for the settings with vectors
bench/graphrag/run.sh                                   # writes to target/graphrag, prints a table
```

## Data

`generate.py` makes up a company: teams, people, systems, incidents and projects, in documents that
are named graphs. `ontology.ttl` says how its terms relate. The seed fixes everything. Each question
comes from a template and has a SPARQL query, whose answer over all facts and conclusions is the
right one.

There are four kinds of questions. One step: a property of the entity in the question. List: all
entities with a relation to it. Several steps: a path over two or more documents. Conclusion: the
answer is stated nowhere and follows from the ontology.

About half of the templates are marked `dev`: the constants in `sparq-rag` were chosen with them.
The others are `test`. Don't tune with them. If you change the retrieval after a look at the test
results, write new templates first.

## Measures

- **right**: the query, run on the facts of the context, gives exactly the right answer. The query may
  read a relation in both directions, but nothing else is concluded for it.
- **with the ontology**: the same, after a reasoner had the facts and the whole ontology. This is the most that
  a reader could get out of the context who knows the ontology by heart.
- **sources right**: each source of a stated fact holds it. The premises of a conclusion stand in its
  sources, each source holds one of them, and the conclusion follows from them.
- **tokens** (four characters each), **facts** and **concluded** per context. `summarize.py --time` prints times,
  which mean little unless the machine is idle.

Each setting switches one part off: the vectors, the graph walk (only facts of the entities that the
search finds, 60 instead of 8), the reasoning, the citations.

## What it can't show

The company is made up and tidy, and the names in its questions are the names in the data. That
favours the search by words over the vectors. Whether a language model reads the answer out of a context, and
cites it, needs a run with a model.
