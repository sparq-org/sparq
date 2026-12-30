//! Measures retrieval without a language model: does the context hold the answer, and do its
//! citations hold? See `bench/graphrag/README.md`.
//!
//! `evaluate DIR [--texts] [--per-template N] [--budget N,N]` reads `company.nq`, `questions.jsonl`
//! and `ontology.ttl` from `DIR`, and
//! `vectors.bin` if it is there. It writes a line of JSON for each question, setting and budget.

use oxrdf::Term;
use serde_json::{json, Value};
use sparq_core::Graph;
use sparq_rag::{Closure, Config, Context, Corpus, Evidence, Fact};
use sparq_reason::{materialize, Profile};
use sparq_vectors::{embed_entities, verbalize, Embedder, EntityTextConfig, VectorStore};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Instant;

const ONTOLOGY: &str = "https://company.example/docs/ontology";

type Error = Box<dyn std::error::Error>;
type Triples = HashSet<[Term; 3]>;

/// Vectors that a model made before: `embed.py` writes them.
#[derive(Clone)]
struct Table {
    dim: usize,
    rows: Arc<HashMap<String, Vec<f32>>>,
}

impl Table {
    /// The number of dimensions, then for each text its length, its bytes and its vector.
    fn read(path: &Path) -> Result<Table, Error> {
        let bytes = std::fs::read(path)?;
        let mut rest = &bytes[..];
        let mut take = |n: usize| -> Result<&[u8], Error> {
            let (head, tail) = rest
                .split_at_checked(n)
                .ok_or("vectors.bin ends too early")?;
            rest = tail;
            Ok(head)
        };
        let number = |b: &[u8]| b.iter().rev().fold(0, |n, &b| n << 8 | usize::from(b));
        let (dim, count) = (number(take(4)?), number(take(4)?));
        let mut rows = HashMap::new();
        for _ in 0..count {
            let len = number(take(4)?);
            let text = String::from_utf8(take(len)?.to_vec())?;
            let floats = take(4 * dim)?.chunks_exact(4);
            rows.insert(
                text,
                floats
                    .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                    .collect(),
            );
        }
        Ok(Table {
            dim,
            rows: Arc::new(rows),
        })
    }
}

impl Embedder for Table {
    fn dim(&self) -> usize {
        self.dim
    }
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        let row = |t: &&str| {
            self.rows
                .get(*t)
                .cloned()
                .ok_or(format!("vectors.bin has no {t:?}"))
        };
        texts.iter().map(row).collect()
    }
}

fn answers(graph: &Graph, query: &str) -> Result<BTreeSet<String>, String> {
    let result = sparq_engine::query(graph, query).map_err(|e| e.to_string())?;
    Ok(result
        .rows
        .iter()
        .flatten()
        .flatten()
        .map(Term::to_string)
        .collect())
}

/// A graph of `triples` and everything that follows from them under OWL 2 RL.
fn closed(triples: &Triples) -> Graph {
    let mut dict = sparq_core::dict::Dict::new();
    let mut ids = triples
        .iter()
        .map(|t| [&t[0], &t[1], &t[2]].map(|x| dict.intern(x)))
        .collect();
    materialize(Profile::OwlRl, &mut dict, &mut ids);
    Graph::from_parts(dict, ids)
}

fn triples(graph: &Graph) -> Triples {
    graph
        .iter_ids()
        .map(|t| t.map(|id| graph.dict().term(id)))
        .collect()
}

fn holds(graph: &Graph, t: &[Term; 3]) -> bool {
    match [&t[0], &t[1], &t[2]].map(|x| graph.id_of(x)) {
        [Some(s), Some(p), Some(o)] => !graph
            .store()
            .scan(&[Some(s), Some(p), Some(o)])
            .rows
            .is_empty(),
        _ => false,
    }
}

/// How many facts of the context have the right sources. A stated fact has to be in each source
/// that it names. An inferred one has to follow from statements that are all in the named sources.
fn right_citations(dataset: &Graph, context: &Context) -> usize {
    let source = |n: &usize| dataset.named_graph(&context.sources[n - 1]);
    let right = |f: &&sparq_rag::Fact| {
        let fact = [f.subject.clone(), f.predicate.clone(), f.object.clone()];
        match &f.evidence {
            Evidence::Stated(s) => {
                !s.is_empty() && s.iter().all(|n| source(n).is_some_and(|g| holds(g, &fact)))
            }
            Evidence::Inferred {
                sources,
                incomplete,
                premises,
            } => {
                let premises: Triples = premises.iter().cloned().collect();
                let graphs: Vec<&Graph> = sources.iter().filter_map(source).collect();
                !incomplete
                    && premises.iter().all(|t| graphs.iter().any(|g| holds(g, t)))
                    && graphs.iter().all(|g| premises.iter().any(|t| holds(g, t)))
                    && holds(&closed(&premises), &fact)
            }
        }
    };
    context.facts().filter(right).count()
}

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
    };
    let dir = Path::new(args.first().ok_or("usage: evaluate DIR")?);
    let per_template: usize = value("--per-template").map_or(Ok(12), |n| n.parse())?;
    let budgets = value("--budget").map_or("500,1000,2000,4000", String::as_str);
    let budgets: Vec<usize> = budgets
        .split(',')
        .map(str::parse)
        .collect::<Result<_, _>>()?;

    let mut dataset =
        Graph::load_dataset(&std::fs::read_to_string(dir.join("company.nq"))?, "nquads")?;
    let ontology = Graph::load_str(
        &std::fs::read_to_string(dir.join("ontology.ttl"))?,
        "turtle",
    )?;
    let axioms = triples(&ontology);
    let inverses: Triples = axioms
        .iter()
        .filter(|t| t[1].to_string().ends_with("#inverseOf>"))
        .cloned()
        .collect();
    dataset.add_named(Term::from_str(&format!("<{ONTOLOGY}>"))?, ontology)?;

    let plain = Corpus::new(&dataset, Closure::None)?;
    let owl = Corpus::new(&dataset, Closure::OwlRl)?;
    let questions = std::fs::read_to_string(dir.join("questions.jsonl"))?;
    let mut taken: BTreeMap<String, usize> = BTreeMap::new();
    let mut asked: Vec<(Value, BTreeSet<String>)> = Vec::new();
    for line in questions.lines() {
        let q: Value = serde_json::from_str(line)?;
        let template = q["id"]
            .as_str()
            .and_then(|i| i.rsplit_once('-'))
            .ok_or("a question without id")?
            .0;
        let gold = answers(
            owl.graph(),
            q["query"].as_str().ok_or("a question without query")?,
        )?;
        let n = taken.entry(template.to_owned()).or_default();
        if !gold.is_empty() && *n < per_template {
            *n += 1;
            asked.push((q, gold));
        }
    }

    let texts = EntityTextConfig::default();
    if args.iter().any(|a| a == "--texts") {
        let mut all: BTreeSet<String> = asked
            .iter()
            .filter_map(|q| Some(q.0["question"].as_str()?.to_owned()))
            .collect();
        for corpus in [&plain, &owl] {
            let g = corpus.graph();
            for id in g.iter_ids().flatten().collect::<BTreeSet<_>>() {
                all.extend(verbalize(g, &g.dict().term(id), &texts));
            }
            all.extend(corpus.property_names(&Config::default().languages));
        }
        println!("{}", serde_json::to_string(&all)?);
        return Ok(());
    }

    let table = dir.join("vectors.bin");
    let with_vectors = |closure, name: &str| -> Result<Option<Corpus>, Error> {
        if !table.exists() {
            return Ok(None);
        }
        let table = Table::read(&table)?;
        let corpus = Corpus::new(&dataset, closure)?;
        let mut store = VectorStore::create(dir.join(name), table.dim)?;
        embed_entities(corpus.graph(), &mut store, &table, &texts)?;
        store.finalize()?;
        Ok(Some(corpus.with_vectors(store, table)?))
    };
    let owl_vectors = with_vectors(Closure::OwlRl, "owl.spqv")?;
    let plain_vectors = with_vectors(Closure::None, "plain.spqv")?;

    // A search over descriptions of entities needs many of them to fill the same space.
    let whole = Config::default();
    let entities = Config {
        hops: 0,
        seeds: 60,
        ..whole.clone()
    };
    let silent = Config {
        citations: false,
        ..whole.clone()
    };
    let mut settings: Vec<(&str, &Corpus, &Config)> = Vec::new();
    if let (Some(owl), Some(plain)) = (&owl_vectors, &plain_vectors) {
        settings.push(("all", owl, &whole));
        settings.push(("no graph walk", owl, &entities));
        settings.push(("no reasoning", plain, &whole));
        settings.push(("no citations", owl, &silent));
        settings.push(("neither walk nor reasoning", plain, &entities));
    }
    settings.push(("no vectors", &owl, &whole));

    let measure =
        &|(name, corpus, config): (&str, &Corpus, &Config)| -> Result<Vec<Value>, String> {
            let mut rows = Vec::new();
            for &budget in &budgets {
                let config = Config {
                    budget,
                    ..config.clone()
                };
                for (q, gold) in &asked {
                    let (question, query) = (
                        q["question"].as_str().unwrap_or(""),
                        q["query"].as_str().unwrap_or(""),
                    );
                    let start = Instant::now();
                    let context = corpus.retrieve(question, &config)?;
                    let time = start.elapsed();
                    let facts: Triples = context
                        .facts()
                        .map(|f| [f.subject.clone(), f.predicate.clone(), f.object.clone()])
                        .collect();
                    // "x maintains y" and "y is maintained by x" say the same.
                    let read = answers(&closed(&facts.union(&inverses).cloned().collect()), query)?;
                    let reasoned =
                        answers(&closed(&facts.union(&axioms).cloned().collect()), query)?;
                    let inferred = |f: &&Fact| matches!(f.evidence, Evidence::Inferred { .. });
                    rows.push(json!({
                        "setting": name,
                        "budget": budget,
                        "id": q["id"],
                        "part": q["part"],
                        "kind": q["kind"],
                        "gold": gold.len(),
                        "read": read.intersection(gold).count(),
                        "read_wrong": read.difference(gold).count(),
                        "reasoned": reasoned.intersection(gold).count(),
                        "reasoned_wrong": reasoned.difference(gold).count(),
                        "tokens": context.tokens,
                        "facts": facts.len(),
                        "inferred": context.facts().filter(inferred).count(),
                        "cited": config.citations.then(|| right_citations(&dataset, &context)),
                        "microseconds": time.as_micros() as u64,
                    }));
                }
            }
            Ok(rows)
        };
    let rows: Vec<Vec<Value>> = std::thread::scope(|scope| {
        let runs: Vec<_> = settings
            .into_iter()
            .map(|s| scope.spawn(move || measure(s)))
            .collect();
        let done = runs
            .into_iter()
            .map(|r| r.join().map_err(|_| "a run broke down".to_owned())?);
        done.collect::<Result<_, String>>()
    })?;
    for row in rows.iter().flatten() {
        println!("{row}");
    }
    Ok(())
}
