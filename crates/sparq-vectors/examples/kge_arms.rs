//! Does an upper ontology help a model to find missing links in a graph? This runs
//! [`run_arms`](sparq_vectors::run_arms) on Turtle files and prints one JSON line for each arm
//! and seed. `bench/fo-km/round2/links.py` calls it with the graph and the arms of that benchmark.
//!
//! ```sh
//! cargo run -p sparq-vectors --release --features kge --example kge_arms -- \
//!   --graph graph.ttl --class http://ex/Task --class http://ex/Crate \
//!   --relation "http://ex/partOf http://ex/Task http://ex/Task" \
//!   --arm none= --arm bfo=overlay.ttl,more.ttl --seeds 1,2,3 --part test
//! ```
//!
//! The graph that the model sees has the instances of the `--class` classes, their types, the
//! subclass axioms and the triples of the `--relation` relations. A relation is a property with
//! the class of its subjects and that of its objects, so one property can give several relations.
//! These two classes are its declared domain and range.

use sparq_core::dict::{Id, NO_ID};
use sparq_core::Graph;
use sparq_vectors::{run_arms, EvalConfig, RankedPart, SamplingMode};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::sync::Mutex;

const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";

#[derive(Default)]
struct Args {
    /// All `--graph` files in one Turtle document.
    graph: String,
    classes: Vec<String>,
    relations: Vec<[String; 3]>,
    /// Name and overlay.
    arms: Vec<(String, String)>,
    seeds: Vec<u64>,
    part: String,
    uniform: bool,
    epochs: Option<usize>,
    dim: Option<usize>,
    l2: Option<f32>,
}

fn read(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))
}

fn number<T: std::str::FromStr>(text: &str) -> Result<T, String> {
    text.parse().map_err(|_| format!("not a number: {text}"))
}

fn args(mut words: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut found = Args::default();
    while let Some(flag) = words.next() {
        if flag == "--uniform" {
            found.uniform = true;
            continue;
        }
        let value = words.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--graph" => found.graph += &(read(&value)? + "\n"),
            "--class" => found.classes.push(value),
            "--relation" => {
                let parts: Vec<String> = value.split(' ').map(String::from).collect();
                let relation = parts.try_into().map_err(|_| format!("not a relation: {value}"))?;
                found.relations.push(relation);
            }
            "--arm" => {
                let (name, files) = value.split_once('=').ok_or(format!("not an arm: {value}"))?;
                let texts = files.split(',').filter(|f| !f.is_empty()).map(read);
                let overlay = texts.collect::<Result<Vec<_>, _>>()?.join("\n");
                found.arms.push((name.to_string(), overlay));
            }
            "--seeds" => found.seeds = value.split(',').map(number).collect::<Result<_, _>>()?,
            "--part" => found.part = value,
            "--epochs" => found.epochs = Some(number(&value)?),
            "--dim" => found.dim = Some(number(&value)?),
            "--l2" => found.l2 = Some(number(&value)?),
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    if found.relations.is_empty() || found.arms.is_empty() || found.seeds.is_empty() {
        return Err("needs at least one --relation, one --arm and --seeds".into());
    }
    Ok(found)
}

/// The graph that the model sees, as N-Triples, and the number of triples of each relation.
fn reduce(args: &Args) -> Result<(String, Vec<usize>), String> {
    let (dict, triples) = Graph::parse_to_triples(&args.graph, "turtle")?;
    let id = |iri: &str| match dict.lookup_iri(iri) {
        NO_ID => Err(format!("the graph has no {iri}")),
        id => Ok(id),
    };
    let (a, below) = (id(TYPE)?, id(&format!("{RDFS}subClassOf"))?);
    let classes: BTreeSet<Id> = args.classes.iter().map(|c| id(c)).collect::<Result<_, _>>()?;
    let mut types: BTreeMap<Id, BTreeSet<Id>> = BTreeMap::new();
    for &[s, p, o] in &triples {
        if p == a && classes.contains(&o) {
            types.entry(s).or_default().insert(o);
        }
    }
    let mut lines = BTreeSet::new();
    let mut counts = Vec::new();
    for &[s, p, o] in &triples {
        // Between classes, or the class of a thing.
        if (p == below && classes.contains(&s)) || (p == a && classes.contains(&o)) {
            lines.insert(format!("{} {} {} .", dict.term(s), dict.term(p), dict.term(o)));
        }
    }
    let is = |thing: Id, class: Id| types.get(&thing).is_some_and(|t| t.contains(&class));
    for (n, [property, from, to]) in args.relations.iter().enumerate() {
        let (p, d, r) = (id(property)?, id(from)?, id(to)?);
        let name = format!("<urn:relation:{n}>");
        lines.insert(format!("{name} <{RDFS}domain> <{from}> ."));
        lines.insert(format!("{name} <{RDFS}range> <{to}> ."));
        let pairs: BTreeSet<[Id; 2]> = triples
            .iter()
            .filter(|&&[s, q, o]| q == p && is(s, d) && is(o, r))
            .map(|&[s, _, o]| [s, o])
            .collect();
        counts.push(pairs.len());
        for [s, o] in pairs {
            lines.insert(format!("{} {name} {} .", dict.term(s), dict.term(o)));
        }
    }
    Ok((lines.into_iter().collect::<Vec<_>>().join("\n"), counts))
}

fn run() -> Result<(), String> {
    let args = args(std::env::args().skip(1))?;
    let part = match args.part.as_str() {
        "valid" => RankedPart::Valid,
        "test" => RankedPart::Test,
        other => return Err(format!("--part is valid or test, not {other:?}")),
    };
    let (graph, counts) = reduce(&args)?;
    let mut cfg = EvalConfig::small(0);
    cfg.train.sampling = if args.uniform {
        SamplingMode::Unconstrained
    } else {
        SamplingMode::TypeConstrained
    };
    cfg.train.epochs = args.epochs.unwrap_or(cfg.train.epochs);
    cfg.train.dim = args.dim.unwrap_or(cfg.train.dim);
    cfg.train.l2 = args.l2.unwrap_or(cfg.train.l2);
    println!("{{\"relations\": {counts:?}, \"triples\": {}}}", graph.lines().count());

    let overlays: Vec<&str> = args.arms.iter().map(|(_, text)| text.as_str()).collect();
    // Each seed is a run of its own, so they can share the processors.
    let left = Mutex::new(args.seeds.iter().rev().copied().collect::<Vec<u64>>());
    let failed = Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(1, |n| n.get()) {
            scope.spawn(|| loop {
                let Some(seed) = left.lock().unwrap().pop() else { break };
                match run_arms(&graph, "nt", &overlays, cfg, &[seed], part) {
                    Ok(runs) => {
                        let mut text = String::new();
                        for ((name, _), run) in args.arms.iter().zip(&runs) {
                            let run = &run[0];
                            let _ = writeln!(
                                text,
                                "{{\"arm\": {name:?}, \"seed\": {seed}, \"queries\": {}, \
                                 \"mrr\": {}, \"all_candidates\": {}, \"right_type\": {}, \"ruled_out\": {}}}",
                                run.masked.queries,
                                run.masked.mrr,
                                run.all_candidates.mrr,
                                run.right_type.mrr,
                                run.ruled_out,
                            );
                        }
                        print!("{text}");
                    }
                    Err(e) => {
                        left.lock().unwrap().clear();
                        *failed.lock().unwrap() = Some(e);
                    }
                }
            });
        }
    });
    failed.into_inner().unwrap().map_or(Ok(()), Err)
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EX: &str = "http://ex/";

    fn parsed(words: &[&str]) -> Result<Args, String> {
        args(words.iter().map(|w| w.to_string()))
    }

    fn graph(text: &str, classes: &[&str], relations: &[[&str; 3]]) -> Result<(String, Vec<usize>), String> {
        let iri = |name: &&str| format!("{EX}{name}");
        reduce(&Args {
            graph: format!("@prefix : <{EX}> . @prefix rdfs: <{RDFS}> .\n{text}"),
            classes: classes.iter().map(iri).collect(),
            relations: relations.iter().map(|r| [iri(&r[0]), iri(&r[1]), iri(&r[2])]).collect(),
            ..Args::default()
        })
    }

    #[test]
    fn a_property_becomes_one_relation_for_each_pair_of_classes() {
        let (text, counts) = graph(
            ":Task rdfs:subClassOf :Action . :Person rdfs:subClassOf :Agent .\n\
             :part rdfs:domain :Action .\n\
             :a a :Task ; :part :b ; :by :p ; rdfs:label \"a\" .\n\
             :b a :Task ; :part :f . :c a :Crate . :f a :Feature ; :part :c . :p a :Person .",
            &["Task", "Crate", "Feature"],
            &[["part", "Task", "Task"], ["part", "Feature", "Crate"], ["part", "Crate", "Task"]],
        )
        .unwrap();
        assert_eq!(counts, [1, 1, 0]);
        let mut lines: Vec<String> = text.lines().map(|l| l.replace(RDFS, "rdfs:")).collect();
        lines = lines.iter().map(|l| l.replace(TYPE, "a").replace(EX, "")).collect();
        lines.sort();
        // No label, no person, and nothing about the property itself.
        assert_eq!(
            lines,
            [
                "<Task> <rdfs:subClassOf> <Action> .",
                "<a> <a> <Task> .",
                "<a> <urn:relation:0> <b> .",
                "<b> <a> <Task> .",
                "<c> <a> <Crate> .",
                "<f> <a> <Feature> .",
                "<f> <urn:relation:1> <c> .",
                "<urn:relation:0> <rdfs:domain> <Task> .",
                "<urn:relation:0> <rdfs:range> <Task> .",
                "<urn:relation:1> <rdfs:domain> <Feature> .",
                "<urn:relation:1> <rdfs:range> <Crate> .",
                "<urn:relation:2> <rdfs:domain> <Crate> .",
                "<urn:relation:2> <rdfs:range> <Task> .",
            ]
        );
    }

    #[test]
    fn a_name_that_the_graph_does_not_have_is_an_error() {
        let text = ":Task rdfs:subClassOf :Action . :a a :Task .";
        assert_eq!(graph(text, &["Tsak"], &[]).unwrap_err(), "the graph has no http://ex/Tsak");
        let relation = [["part", "Task", "Task"]];
        assert_eq!(graph(text, &["Task"], &relation).unwrap_err(), "the graph has no http://ex/part");
    }

    #[test]
    fn options_that_make_no_sense_are_errors() {
        let good = ["--relation", "p d r", "--arm", "none=", "--seeds", "1,2", "--uniform", "--l2", "0.5"];
        let args = parsed(&good).unwrap();
        assert_eq!((args.seeds.as_slice(), args.uniform, args.l2), (&[1, 2][..], true, Some(0.5)));
        assert_eq!(args.arms, [("none".to_string(), String::new())]);
        for (words, says) in [
            (&good[..4], "needs at least one"),
            (&["--seeds"], "--seeds needs a value"),
            (&["--seeds", "1,x"], "not a number: x"),
            (&["--relation", "p d"], "not a relation: p d"),
            (&["--arm", "none"], "not an arm: none"),
            (&["--graph", "/no/such/file"], "/no/such/file: "),
            (&["--sead", "1"], "unknown option --sead"),
        ] {
            let error = parsed(words).err().unwrap();
            assert!(error.starts_with(says), "{error}");
        }
    }
}
