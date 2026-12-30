//! Blank node labels mean nothing outside their answer (SPARQL 1.1 Query Results JSON Format,
//! 3.2.2). The functions that take a plan must never join two answers by label.
#![cfg(feature = "fedclient")]

use sparq_core::Graph;
use sparq_fedclient::{
    materialize_multi_source, materialize_single_source, stream_multi_source,
    stream_single_source, EgressGuard, Endpoint, FedError, FederatedSource, InterpError,
    Relation, SolutionStream, SourceResolver, StreamOptions, Transport,
};
use sparq_fedplan::{
    plan_bgp, select_sources, Bgp, JoinTree, PatternSources, PlanOptions, PredPartition,
    SourceDescriptor, SourceId, Term, TriplePattern, Var,
};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

type Source = Arc<dyn FederatedSource + Send + Sync>;

/// Answers from a graph, and numbers the blank nodes of each answer from `b0`, which the
/// results format allows. So the same label often means another node in the next answer.
struct Renumbering(Graph);

impl Transport for Renumbering {
    fn fetch(&self, _endpoint: &str, query: &str) -> Result<String, String> {
        let body = sparq_engine::query_json(&self.0, query)?;
        let mut answer: serde_json::Value = serde_json::from_str(&body).unwrap();
        let mut seen: Vec<String> = Vec::new();
        for row in answer["results"]["bindings"].as_array_mut().unwrap() {
            for term in row.as_object_mut().unwrap().values_mut() {
                if term["type"] == "bnode" {
                    let label = term["value"].as_str().unwrap().to_owned();
                    let at = seen.iter().position(|l| *l == label).unwrap_or(seen.len());
                    if at == seen.len() {
                        seen.push(label);
                    }
                    term["value"] = format!("b{at}").into();
                }
            }
        }
        Ok(answer.to_string())
    }
}

/// One source for each part of the data. The query is a list of patterns of variables and
/// predicates, such as `x p y`.
struct Setup {
    sources: Vec<Source>,
    #[cfg(feature = "fedclient-adaptive")]
    descriptors: Vec<SourceDescriptor>,
    bgp: Bgp,
    selection: Vec<PatternSources>,
    tree: JoinTree,
}

const PREDICATES: [&str; 3] = ["p", "q", "r"];

fn setup(parts: &[Vec<[String; 3]>], patterns: &[[&str; 3]]) -> Option<Setup> {
    let mut sources: Vec<Source> = Vec::new();
    let mut descriptors = Vec::new();
    for (i, triples) in parts.iter().enumerate() {
        let host = format!("m{i}.example");
        let guard = EgressGuard::deny_private().allow_host(host.clone());
        let transport = Box::new(Renumbering(graph(triples)));
        sources.push(Arc::new(Endpoint::with_guard(format!("http://{host}/"), transport, guard)));
        let mut descriptor =
            SourceDescriptor::builder(SourceId::new(host)).total_triples(triples.len() as u64);
        for p in PREDICATES {
            let count = triples.iter().filter(|t| t[1] == p).count() as u64;
            if count > 0 {
                descriptor = descriptor.predicate(PredPartition {
                    predicate: format!("urn:{p}"),
                    triples: count,
                    distinct_subjects: count,
                    distinct_objects: count,
                });
            }
        }
        descriptors.push(descriptor.build());
    }
    let var = |v: &str| Term::Var(Var::new(v));
    let patterns = patterns.iter();
    let patterns = patterns.map(|[s, p, o]| {
        TriplePattern::new(var(s), Term::Iri(format!("urn:{p}")), var(o))
    });
    let bgp = Bgp::new(patterns.collect());
    let selection = select_sources(&bgp, &descriptors);
    let tree = plan_bgp(&bgp, &selection, &descriptors, &PlanOptions::default())?;
    Some(Setup {
        sources,
        #[cfg(feature = "fedclient-adaptive")]
        descriptors,
        bgp,
        selection,
        tree,
    })
}

/// Names are IRIs, or blank nodes if they start with `_:`.
fn graph(triples: &[[String; 3]]) -> Graph {
    let node = |n: &String| match n.starts_with("_:") {
        true => n.clone(),
        false => format!("<urn:{n}>"),
    };
    let line = |t: &[String; 3]| format!("{} <urn:{}> {} .\n", node(&t[0]), t[1], node(&t[2]));
    Graph::load_str(&triples.iter().map(line).collect::<String>(), "ntriples").unwrap()
}

/// The rows of a relation, sorted by the names of the variables and by content.
type Rows = Vec<Vec<String>>;

/// The solutions with `_` for each blank node, or `None` if the query was refused.
fn rows(answer: Result<Relation, InterpError>) -> Option<Rows> {
    let answer = match answer {
        Err(InterpError::Source(FedError::Unsupported(why))) => {
            assert!(why.contains("blank node"), "{why}");
            return None;
        }
        other => other.unwrap(),
    };
    let mut columns: Vec<usize> = (0..answer.vars.len()).collect();
    columns.sort_by_key(|&c| &answer.vars[c]);
    let cell = |term: &Option<oxrdf::Term>| match term {
        Some(oxrdf::Term::BlankNode(_)) => "_".to_owned(),
        term => term.as_ref().unwrap().to_string(),
    };
    let row = |r: &Vec<_>| columns.iter().map(|&c| cell(&r[c])).collect();
    let mut rows: Rows = answer.rows.iter().map(row).collect();
    rows.sort();
    Some(rows)
}

impl Setup {
    /// The answers of the functions for several sources, and of those for one if there is one.
    fn answers(&self) -> Vec<Result<Relation, InterpError>> {
        let sources = self.sources.iter();
        let borrowed: Vec<&dyn FederatedSource> = sources.map(|s| s.as_ref() as _).collect();
        let resolver = &SourceResolver::new(&self.bgp, &borrowed);
        let (selection, tree) = (&self.selection[..], &self.tree);
        let options = StreamOptions::default();
        let mut out = vec![
            materialize_multi_source(resolver, selection, tree),
            stream_multi_source(resolver, selection, &self.sources, tree, &options)
                .and_then(collect),
        ];
        if let [source] = &self.sources[..] {
            out.push(materialize_single_source(resolver, selection, source.as_ref(), tree));
            out.push(
                stream_single_source(resolver, selection, source.clone(), tree, &options)
                    .and_then(collect),
            );
        }
        #[cfg(feature = "fedclient-adaptive")]
        out.extend(self.adaptive_answers(resolver));
        out
    }

    #[cfg(feature = "fedclient-adaptive")]
    fn adaptive_answers(&self, resolver: &SourceResolver) -> Vec<Result<Relation, InterpError>> {
        use sparq_fedclient::{execute_adaptive_multi_source, execute_adaptive_single_source};
        let (bgp, descriptors) = (&self.bgp, &self.descriptors[..]);
        let (selection, tree) = (&self.selection[..], &self.tree);
        let (options, policy) = (PlanOptions::default(), Default::default());
        let mut out = vec![execute_adaptive_multi_source(
            bgp, descriptors, resolver, selection, tree, options, policy,
        )];
        if let [source] = &self.sources[..] {
            let (source, options, policy) = (source.as_ref(), Default::default(), Default::default());
            out.push(execute_adaptive_single_source(
                bgp, descriptors, resolver, selection, source, tree, options, policy,
            ));
        }
        out.into_iter().map(|answer| answer.map(|a| a.relation)).collect()
    }
}

fn collect(stream: SolutionStream) -> Result<Relation, InterpError> {
    let solutions = stream.collect_solutions().map_err(InterpError::Source)?;
    let vars = solutions.first().map(|s| s.vars.clone()).unwrap_or_default();
    let rows = solutions.into_iter().map(|s| s.cells).collect();
    Ok(Relation { vars, rows })
}

fn triples(text: &str) -> Vec<[String; 3]> {
    let triple = |t: &str| {
        let mut words = t.split_whitespace().map(str::to_owned);
        std::array::from_fn(|_| words.next().unwrap())
    };
    text.split('.').map(triple).collect()
}

/// All functions agree on `expected`, `None` for a refused query.
fn check(parts: &[&str], patterns: &[[&str; 3]], expected: Option<&[&[&str]]>) {
    let parts: Vec<_> = parts.iter().map(|p| triples(p)).collect();
    let expected: Option<Rows> = expected.map(|rows| {
        let name = |n: &&str| if *n == "_" { "_".to_owned() } else { format!("<urn:{n}>") };
        rows.iter().map(|r| r.iter().map(name).collect()).collect()
    });
    for answer in setup(&parts, patterns).unwrap().answers() {
        assert_eq!(rows(answer), expected, "{parts:?} {patterns:?}");
    }
}

#[test]
fn nodes_of_different_sources_never_join() {
    check(&["_:a p x", "_:b q y"], &[["s", "p", "o"], ["s", "q", "t"]], Some(&[]));
    check(&["_:a p x . n p x", "_:b q y . n q y"], &[["s", "p", "o"], ["s", "q", "t"]], Some(&[&["x", "n", "y"]]));
}

#[test]
fn one_source_asked_twice_is_refused() {
    // The two answers call different nodes b0, and nobody can tell which is which.
    check(&["_:a p x . _:b q y"], &[["s", "p", "o"], ["s", "q", "t"]], None);
    check(&["_:a p x . _:a q y", "n p x"], &[["s", "p", "o"], ["s", "q", "t"]], None);
}

#[test]
fn other_variables_may_hold_blank_nodes() {
    check(&["n p _:a . n q _:b"], &[["s", "p", "o"], ["s", "q", "t"]], Some(&[&["_", "n", "_"]]));
    check(&["_:a p x . _:a p y"], &[["s", "p", "o"]], Some(&[&["x", "_"], &["y", "_"]]));
}

/// The rows of a solution set say which blank nodes are the same node.
#[test]
fn labels_keep_nodes_apart_in_the_solutions() {
    let check = |parts: &[&str], patterns: &[[&str; 3]], expected: usize| {
        let parts: Vec<_> = parts.iter().map(|p| triples(p)).collect();
        for answer in setup(&parts, patterns).unwrap().answers() {
            let answer = answer.unwrap();
            let cells = answer.rows.iter().flatten().flatten();
            let nodes: HashSet<_> = cells.filter(|t| t.is_blank_node()).collect();
            assert_eq!(nodes.len(), expected, "{parts:?} {patterns:?}");
        }
    };
    check(&["_:a p x", "_:a p y"], &[["s", "p", "o"]], 2);
    check(&["n p _:a . n q _:b"], &[["s", "p", "o"], ["s", "q", "t"]], 2);
    check(&["_:a p x . _:a p y"], &[["s", "p", "o"]], 1);
    check(&["_:a p x . _:b p y"], &[["s", "p", "o"]], 2);
}

/// Random data and queries: a query is refused, or gets the answer of nested loops over all the
/// data, where each source has its own blank nodes.
#[test]
fn answers_equal_those_over_the_merged_data() {
    let cases = std::env::var("BLANK_CASES").map_or(300, |n| n.parse().unwrap());
    let mut state = 7u64;
    let mut below = |n: u64| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 33) % n
    };
    let (mut refused, mut answered, mut nodes) = (0, 0, 0);
    for case in 0..cases {
        let mut parts = vec![Vec::new(); 1 + below(3) as usize];
        for _ in 0..2 + below(9) {
            let part = below(parts.len() as u64) as usize;
            let mut node = || match below(4) {
                0 => format!("_:n{part}x{}", below(2)),
                _ => format!("i{}", below(3)),
            };
            let (s, o) = (node(), node());
            let triple = [s, PREDICATES[below(3) as usize].to_owned(), o];
            if !parts[part].contains(&triple) {
                parts[part].push(triple);
            }
        }
        // A chain or a star, so every pattern shares a variable with an earlier one.
        let vars = ["a", "b", "c", "d"];
        let mut patterns = Vec::new();
        for i in 0..1 + below(3) as usize {
            let (old, new) = (vars[below(i as u64 + 1) as usize], vars[i + 1]);
            let p = PREDICATES[below(3) as usize];
            patterns.push(if below(2) == 0 { [old, p, new] } else { [new, p, old] });
        }
        let Some(setup) = setup(&parts, &patterns) else {
            continue; // no source has one of the predicates
        };
        let expected = merged(&parts, &patterns);
        for answer in setup.answers().into_iter().map(rows) {
            let Some(rows) = answer else {
                refused += 1;
                continue;
            };
            assert_eq!(rows, expected, "case {case}: {parts:?} {patterns:?}");
            answered += usize::from(!rows.is_empty());
            nodes += usize::from(rows.iter().flatten().any(|n| n == "_"));
        }
    }
    println!("{refused} refused, {answered} with rows, {nodes} with blank nodes");
    assert!(refused > cases / 20 && answered > cases / 5 && nodes > cases / 20);
}

/// The answer over all the data. A triple that two sources hold counts twice, as documented.
fn merged(parts: &[Vec<[String; 3]>], patterns: &[[&str; 3]]) -> Rows {
    let mut solutions = vec![BTreeMap::new()];
    for [s, p, o] in patterns {
        let mut next = Vec::new();
        for solution in &solutions {
            for [ts, tp, to] in parts.iter().flatten() {
                let mut solution: BTreeMap<&str, &String> = solution.clone();
                let fits = tp == p
                    && *solution.entry(s).or_insert(ts) == ts
                    && *solution.entry(o).or_insert(to) == to;
                if fits {
                    next.push(solution);
                }
            }
        }
        solutions = next;
    }
    let name = |n: &&String| if n.starts_with("_:") { "_".into() } else { format!("<urn:{n}>") };
    let mut rows: Rows = solutions.iter().map(|s| s.values().map(name).collect()).collect();
    rows.sort();
    rows
}
