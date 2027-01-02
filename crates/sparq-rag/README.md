# sparq-rag

<p>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
</p>

Retrieval for language models over an RDF dataset. A question goes in. Facts with their sources come
out, as a short text that never has more tokens than you allow. No model runs in this crate, and
nothing else in the workspace depends on it.

[`sparq-nlq`](../sparq-nlq/README.md) lets a model write a SPARQL query for a question. Use this
crate when the model should read the facts instead, for example because the question is vague or the
answer must name its sources.

## 🚀 Quickstart

The name of each named graph is the source of the statements in it.

```rust
use sparq_core::Graph;
use sparq_rag::{Closure, Config, Corpus};

let dataset = Graph::load_dataset(r#"
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix : <http://ex/> .
    <http://doc/terms>    { :dependsOn a owl:TransitiveProperty . }
    <http://doc/checkout> { :checkout rdfs:label "Checkout" ; :dependsOn :ledger . }
    <http://doc/ledger>   { :ledger rdfs:label "Ledger" ; :dependsOn :postgres . }
"#, "trig")?;
let corpus = Corpus::new(&dataset, Closure::OwlRl)?;

let context = corpus.retrieve("What does Checkout depend on?", &Config::default())?;
assert!(context.text.contains("depends on: Ledger [1]; postgres [1+2+3]"));

// Put `context.text` in front of the question. Then see whether the answer names real sources:
let check = context.check_citations("Checkout needs the ledger [1] and Postgres [1+3], see also [7].");
assert_eq!((check.known, check.unknown), (vec![1, 3], vec![7]));
# Ok::<(), Box<dyn std::error::Error>>(())
```

`[1+2+3]` marks a conclusion: nobody wrote it down, but it follows from these three documents
together. `cargo run -p sparq-rag --example ask -- data.trig "a question"` prints the text for a file
of yours.

## ✨ Features

- **Finds the start.** BM25 over all literals of the dataset, and nearest vectors if you add a store and a
  model with `Corpus::with_vectors`. If you already know the entities, pass them to `retrieve_from`.
- **Walks the graph.** From the start entities along the most promising facts first. A fact counts
  more if the question speaks about its property, and less if the entity has many facts of its kind.
- **Reasons if you want.** `Closure` takes RDFS, OWL 2 RL or rules of your own, such as compiled N3 rules.
- **Names its sources.** Each stated fact has the documents that state it. Each conclusion has the
  statements that it follows from, with nothing superfluous, and the documents that hold them. A conclusion for
  which the search finds no such statements within its limits stays out.
- **Fits.** `Config::budget` is a hard limit. `Config::count_tokens` takes the tokenizer of your model.
- **Does not mislead.** `(12 more)` marks a shortened list. Two entities with the same name get different
  names in the text. A name in the data can't bring its own citation or line.
- **Machine-readable.** `Context` has all facts, scores and premises as values; `to_json` writes them.

### Limits

- `check_citations` finds sources that don't exist. It can't tell whether a source supports a sentence.
- Rules of your own have to be monotone: with more statements, they may only conclude more. What they say
  without any statement has no source, `[?]`.
- The dataset is read once and lives in memory. Build a new `Corpus` after a change.

## 📚 Learn more

- **How-to**: [`skills/genai-retrieval/SKILL.md`](../../skills/genai-retrieval/SKILL.md).
- **Evaluation**: [`bench/graphrag`](../../bench/graphrag/README.md) measures, without a language model,
  whether a context holds the answer and whether its sources are right, and switches each part off.
- **API reference**: `cargo doc -p sparq-rag --open` (not on crates.io: `publish = false`).
- **Contribute**: [`AGENTS.md`](../../AGENTS.md).

## License

[MIT](../../LICENSE).
