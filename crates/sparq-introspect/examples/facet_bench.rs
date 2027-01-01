//! Facet counts from [`facets`] and from the same questions in SPARQL.
//!
//! `cargo run -p sparq-introspect --release --example facet_bench [-- --smoke | --subjects N]`
//!
//! `queries` asks for each distribution on its own, like a client that shows the top values.
//! `grouped` asks for all counts at once and ranks them itself.

use oxrdf::Term;
use sparq_core::Graph;
use sparq_engine::query;
use sparq_introspect::{facets, Counted, FacetRequest, FacetResponse, PredicateValues};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::time::{Duration, Instant};

const EX: &str = "http://example.com/";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const XSD_INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";

fn generated_graph(subjects: usize) -> Graph {
    let mut nt = String::new();
    for i in 0..subjects {
        // Neighbours differ in every property.
        let x = i.wrapping_mul(2_654_435_761) >> 7;
        let class = if x % 9 == 0 { "Featured" } else { "Item" };
        let color = ["red", "green", "blue", "amber"][x % 4];
        let region = ["north", "south", "east"][x / 4 % 3];
        let (size, other) = (x / 12 % 500, x % subjects);
        let _ = write!(
            nt,
            "<{EX}s{i}> <{RDF_TYPE}> <{EX}{class}> .\n\
             <{EX}s{i}> <{EX}color> \"{color}\" .\n\
             <{EX}s{i}> <{EX}region> \"{region}\" .\n\
             <{EX}s{i}> <{EX}size> \"{size}\"^^<{XSD_INTEGER}> .\n\
             <{EX}s{i}> <{EX}label> \"thing {i}\"@en .\n\
             <{EX}s{i}> <{EX}near> <{EX}s{other}> .\n"
        );
        if x % 5 == 0 {
            let _ = writeln!(nt, "<{EX}s{i}> <{EX}tag> \"promoted\" .");
        }
    }
    Graph::load_str(&nt, "ntriples").expect("generated N-Triples is valid")
}

fn scenarios() -> [(&'static str, FacetRequest); 6] {
    let iri = |name: &str| format!("{EX}{name}");
    let all = FacetRequest {
        top_k: 20,
        ..Default::default()
    };
    [
        ("all", all.clone()),
        (
            "large class",
            FacetRequest {
                class: Some(iri("Item")),
                ..all.clone()
            },
        ),
        (
            "small class",
            FacetRequest {
                class: Some(iri("Featured")),
                ..all.clone()
            },
        ),
        (
            "class and two filters",
            FacetRequest {
                class: Some(iri("Item")),
                constraints: vec![
                    (iri("region"), "\"south\"".into()),
                    (iri("color"), "\"red\"".into()),
                ],
                ..all.clone()
            },
        ),
        (
            "few subjects",
            FacetRequest {
                constraints: vec![(iri("size"), format!("\"7\"^^<{XSD_INTEGER}>"))],
                ..all.clone()
            },
        ),
        (
            "all, three properties",
            FacetRequest {
                facet_predicates: Some(vec![iri("color"), iri("size"), iri("missing")]),
                top_k: 3,
                ..all
            },
        ),
    ]
}

/// The rows of a SELECT whose last column is a count.
fn counts(graph: &Graph, sparql: &str) -> Vec<(Vec<Term>, u64)> {
    let result = query(graph, sparql).unwrap_or_else(|e| panic!("{e}: {sparql}"));
    let count = |mut row: Vec<Option<Term>>| match row.pop().flatten() {
        Some(Term::Literal(n)) => (
            row.into_iter().flatten().collect(),
            n.value().parse().expect("a count"),
        ),
        _ => panic!("no count: {sparql}"),
    };
    result.rows.into_iter().map(count).collect()
}

/// Classes and properties are plain IRIs in a response, values are N-Triples terms.
fn plain(term: &Term) -> String {
    match term {
        Term::NamedNode(node) => node.as_str().to_owned(),
        other => other.to_string(),
    }
}

fn ranked(mut values: Vec<Counted>, top_k: usize) -> (Vec<Counted>, u64) {
    values.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.iri.cmp(&b.iri)));
    let elided = values.iter().skip(top_k).map(|v| v.count).sum();
    values.truncate(top_k);
    (values, elided)
}

fn sparql_facets(graph: &Graph, req: &FacetRequest, grouped: bool) -> FacetResponse {
    let mut filters = String::new();
    if let Some(class) = &req.class {
        let _ = write!(filters, "?s a <{class}> . ");
    }
    for (predicate, value) in &req.constraints {
        let _ = write!(filters, "?s <{predicate}> {value} . ");
    }
    let subjects = match filters.as_str() {
        "" => "(COUNT(DISTINCT ?s) AS ?n) { ?s ?p ?v }".to_owned(),
        // Each subject has a filter value once.
        filters => format!("(COUNT(*) AS ?n) {{ {filters} }}"),
    };
    let candidates = counts(graph, &format!("SELECT {subjects}"))[0].1;
    let rows = |vars: &str, pattern: &str, end: &str| {
        let sparql = format!(
            "SELECT {vars} (COUNT(*) AS ?n) {{ {filters} {pattern} }} GROUP BY {vars} {end}"
        );
        counts(graph, &sparql)
    };
    let top = format!("ORDER BY DESC(?n) ?v LIMIT {}", req.top_k);

    let mut values: BTreeMap<String, Vec<Counted>> = BTreeMap::new();
    let mut totals: BTreeMap<String, u64> = BTreeMap::new();
    let mut types = Vec::new();
    if !grouped || req.facet_predicates.is_some() {
        for (p, n) in rows("?p", "?s ?p ?v", "") {
            totals.insert(plain(&p[0]), n);
        }
        for (v, count) in rows("?v", &format!("?s <{RDF_TYPE}> ?v"), &top) {
            let iri = plain(&v[0]);
            types.push(Counted { iri, count });
        }
    }
    let requested = req.facet_predicates.clone();
    if grouped {
        let only = requested.as_ref().map_or_else(String::new, |list| {
            format!("FILTER(?p IN (<{}>))", list.join(">, <"))
        });
        for (row, count) in rows("?p ?v", &format!("?s ?p ?v {only}"), "") {
            let predicate = plain(&row[0]);
            if requested.is_none() {
                *totals.entry(predicate.clone()).or_default() += count;
                if predicate == RDF_TYPE {
                    let iri = plain(&row[1]);
                    types.push(Counted { iri, count });
                }
            }
            let iri = row[1].to_string();
            let value = Counted { iri, count };
            values.entry(predicate).or_default().push(value);
        }
    } else {
        for predicate in requested.unwrap_or_else(|| totals.keys().cloned().collect()) {
            let found = rows("?v", &format!("?s <{predicate}> ?v"), &top)
                .into_iter()
                .map(|(v, count)| {
                    let iri = v[0].to_string();
                    Counted { iri, count }
                });
            values.insert(predicate, found.collect());
        }
    }
    for predicate in req.facet_predicates.iter().flatten() {
        values.entry(predicate.clone()).or_default();
    }
    let values = values.into_iter().map(|(predicate, counts)| {
        let total = totals.get(&predicate).copied().unwrap_or(0);
        let (values, _) = ranked(counts, req.top_k);
        PredicateValues {
            elided: total - values.iter().map(|v| v.count).sum::<u64>(),
            predicate,
            values,
        }
    });
    let predicates = totals.iter().map(|(iri, &count)| {
        let iri = iri.clone();
        Counted { iri, count }
    });
    FacetResponse {
        candidates,
        types: ranked(types, req.top_k).0,
        predicates: ranked(predicates.collect(), req.top_k).0,
        values: values.collect(),
        #[cfg(feature = "numeric-facets")]
        numeric: Vec::new(),
    }
}

/// SPARQL orders terms differently from their N-Triples text. Only a tie spanning
/// LIMIT permits another selection, and each substitute must be in that tie.
fn valid_selection(all: &[Counted], selected: &[Counted], limit: usize) -> bool {
    let expected = &all[..limit.min(all.len())];
    if selected == expected {
        return true;
    }
    if limit == 0 || limit >= all.len() || selected.len() != limit {
        return false;
    }
    let cutoff = all[limit - 1].count;
    if all[limit].count != cutoff {
        return false;
    }
    let start = all.partition_point(|v| v.count > cutoff);
    let end = all.partition_point(|v| v.count >= cutoff);
    let tied = &all[start..end];
    selected[..start] == all[..start]
        && selected[start..]
            .windows(2)
            .all(|pair| pair[0].iri < pair[1].iri)
        && selected[start..].iter().all(|v| {
            v.count == cutoff && tied.binary_search_by(|other| other.iri.cmp(&v.iri)).is_ok()
        })
}

type Facets = fn(&Graph, &FacetRequest) -> FacetResponse;

const WAYS: [(&str, Facets); 3] = [
    ("facets", |graph, req| {
        #[allow(unused_mut)]
        let mut response = facets(graph, req);
        #[cfg(feature = "numeric-facets")]
        response.numeric.clear();
        response
    }),
    ("queries", |graph, req| sparql_facets(graph, req, false)),
    ("grouped", |graph, req| sparql_facets(graph, req, true)),
];

fn check(
    graph: &Graph,
    name: &str,
    request: &FacetRequest,
    complete: &OnceCell<FacetResponse>,
    [direct, mut queries, grouped]: [FacetResponse; WAYS.len()],
) -> FacetResponse {
    assert_eq!(direct, grouped, "{name}");
    if direct != queries {
        // A predicate has at most one distinct value per triple. Fetch the full
        // ranking once per scenario on disagreement, outside the timer.
        let all = complete.get_or_init(|| {
            let mut full = request.clone();
            full.top_k = graph.len();
            sparql_facets(graph, &full, true)
        });
        for ((actual, expected), complete) in queries
            .values
            .iter_mut()
            .zip(&direct.values)
            .zip(&all.values)
        {
            assert_eq!(actual.predicate, complete.predicate, "{name}");
            let keep = request.top_k.min(complete.values.len());
            assert_eq!(expected.values, complete.values[..keep], "{name}");
            assert!(
                valid_selection(&complete.values, &actual.values, request.top_k),
                "{name}: invalid selection for {}",
                actual.predicate
            );
            actual.values.clone_from(&expected.values);
        }
    }
    assert_eq!(direct, queries, "{name}");
    direct
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let smoke = args.iter().any(|a| a == "--smoke");
    let subjects = match args.iter().position(|a| a == "--subjects") {
        Some(i) => args[i + 1].parse().expect("a number of subjects"),
        None if smoke => 200,
        None => 200_000,
    };
    let graph = generated_graph(subjects);
    println!("# {} triples", graph.len());
    println!("# scenario\timplementation\tsubjects\tmedian us");
    for (name, request) in scenarios() {
        let complete = OnceCell::new();
        let validate = |responses| check(&graph, name, &request, &complete, responses);
        let reference = validate(WAYS.map(|(_, run)| run(&graph, &request)));
        let mut times = [const { Vec::new() }; WAYS.len()];
        let mut candidates = [0; WAYS.len()];
        for _ in 0..if smoke { 1 } else { 9 } {
            let responses = std::array::from_fn(|i| {
                let (_, run) = WAYS[i];
                let start = Instant::now();
                let response = run(&graph, &request);
                let elapsed = start.elapsed();
                times[i].push(elapsed);
                candidates[i] = response.candidates;
                response
            });
            assert_eq!(validate(responses), reference, "{name}");
        }
        for (((way, _), mut times), found) in WAYS.iter().zip(times).zip(candidates) {
            times.sort_unstable();
            let median: Duration = times[times.len() / 2];
            println!("{name}\t{way}\t{found}\t{}", median.as_micros());
        }
    }
}

#[test]
fn only_distinct_members_of_a_cutoff_tie_can_replace_values() {
    let value = |iri: &str, count| Counted {
        iri: iri.into(),
        count,
    };
    let all = [
        value("a", 4),
        value("b", 2),
        value("c", 2),
        value("d", 2),
        value("e", 1),
    ];
    let pick = |indices: &[usize], limit| {
        let selected: Vec<_> = indices.iter().map(|&i| all[i].clone()).collect();
        valid_selection(&all, &selected, limit)
    };
    assert!(pick(&[], 0));
    assert!(pick(&[0, 2, 3], 3));
    assert!(pick(&[0, 1, 2, 3, 4], 6));
    assert!(!pick(&[0, 1, 1], 3));
    assert!(!pick(&[0, 1, 4], 3));
    assert!(!pick(&[0, 1], 3));
    assert!(!valid_selection(
        &all,
        &[value("other", 4), all[2].clone()],
        2
    ));
    assert!(!valid_selection(&all, &[value("other", 4)], 1));
    assert!(!valid_selection(&all[..1], &[value("other", 4)], 3));
    assert!(!valid_selection(
        &all,
        &[all[0].clone(), value("other", 2)],
        2
    ));
    assert!(!valid_selection(&all, &[all[0].clone(), value("c", 1)], 2));
}
