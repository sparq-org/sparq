//! Prints what a language model would get for a question: `ask FILE "QUESTION"`.
//!
//! `FILE` is TriG or N-Quads. The name of each graph is the source of its statements. Without
//! arguments it asks about a small dataset in this file.

use sparq_core::Graph;
use sparq_rag::{Closure, Config, Corpus};

const SMALL: &str = r#"
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix : <https://company.example/> .
<https://company.example/docs/terms> {
    :dependsOn a owl:TransitiveProperty ; rdfs:label "depends on" .
}
<https://company.example/docs/checkout.md> {
    :checkout rdfs:label "Checkout" ; :dependsOn :ledger .
}
<https://company.example/docs/ledger.md> {
    :ledger rdfs:label "Ledger" ; :dependsOn :postgres .
    :postgres rdfs:label "Postgres" .
}
"#;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (dataset, question) = match args.as_slice() {
        [] => (
            Graph::load_dataset(SMALL, "trig")?,
            "What does Checkout depend on?",
        ),
        [file, question] => {
            let format = if file.ends_with(".trig") {
                "trig"
            } else {
                "nquads"
            };
            (
                Graph::load_dataset(&std::fs::read_to_string(file)?, format)?,
                question.as_str(),
            )
        }
        _ => return Err("usage: ask FILE QUESTION".into()),
    };
    let corpus = Corpus::new(&dataset, Closure::OwlRl)?;
    let start = std::time::Instant::now();
    let context = corpus.retrieve(question, &Config::default())?;
    let time = start.elapsed();
    println!("Question: {question}\n\n{}", context.text);
    eprintln!(
        "{} facts, about {} tokens, {time:?}",
        context.facts().count(),
        context.tokens
    );
    Ok(())
}
