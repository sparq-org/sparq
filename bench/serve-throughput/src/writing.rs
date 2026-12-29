//! Materialize each result once so only the writer is timed.

use crate::{check, median};
use oxrdf::{BaseDirection, BlankNode, Literal, NamedNode, Term, Triple, Variable};
use oxrdfio::RdfFormat;
use sparesults::QueryResultsFormat;
use sparq_engine::{json::to_sparql_json, serialize, QueryResult};
use sparq_server::{graph, results};
use std::time::Instant;

fn iri(i: usize) -> NamedNode {
    NamedNode::new(format!("http://example.org/item/{i}")).unwrap()
}

fn blank(i: usize) -> BlankNode {
    BlankNode::new(format!("group{i}")).unwrap()
}

fn label(directed: bool) -> Literal {
    if directed {
        Literal::new_directional_language_tagged_literal("مرحبا", "ar", BaseDirection::Rtl).unwrap()
    } else {
        Literal::new_language_tagged_literal("مرحبا", "ar").unwrap()
    }
}

fn escaped(i: usize) -> Literal {
    Literal::new_simple_literal(format!(
        "{i} {}",
        "café, \"A&B\" <tag>\t\\path\n".repeat(32)
    ))
}

fn table(columns: &[&str], n: usize, row: impl Fn(usize) -> Vec<Option<Term>>) -> QueryResult {
    QueryResult {
        vars: columns.iter().map(|v| Variable::new(*v).unwrap()).collect(),
        rows: (0..n).map(row).collect(),
    }
}

fn mixed(n: usize, directed: bool) -> QueryResult {
    table(&["item", "group", "label", "rank"], n, |i| {
        vec![
            Some(iri(i).into()),
            Some(blank(i % 16).into()),
            Some(label(directed && i % 2 == 0).into()),
            Some(Literal::from(i as i64).into()),
        ]
    })
}

fn sparse(n: usize) -> QueryResult {
    table(
        &[
            "item", "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k",
        ],
        n,
        |i| {
            let mut row = vec![None; 12];
            row[0] = Some(iri(i).into());
            row[1 + i % 11] =
                Some(Literal::new_simple_literal(if i % 2 == 0 { "" } else { "bound" }).into());
            row
        },
    )
}

fn construct(groups: usize) -> Vec<Triple> {
    let p = NamedNode::new("http://xmlns.com/foaf/0.1/name").unwrap();
    let link = NamedNode::new("http://xmlns.com/foaf/0.1/knows").unwrap();
    (0..groups)
        .flat_map(|i| {
            [
                Triple::new(iri(i), link.clone(), blank(i)),
                Triple::new(blank(i), p.clone(), label(i % 2 == 0)),
                Triple::new(iri(groups + i), p.clone(), Literal::from(i as i64)),
                Triple::new(iri(2 * groups + i), p.clone(), escaped(i)),
            ]
        })
        .collect()
}

type SelectWriter = fn(&QueryResult) -> String;
const SELECT: [(&str, QueryResultsFormat, SelectWriter); 4] = [
    ("json", QueryResultsFormat::Json, to_sparql_json),
    ("xml", QueryResultsFormat::Xml, results::select_to_xml),
    ("csv", QueryResultsFormat::Csv, results::select_to_csv),
    ("tsv", QueryResultsFormat::Tsv, results::select_to_tsv),
];

type GraphWriter = fn(&[Triple]) -> String;
fn graph_writers() -> [(&'static str, RdfFormat, GraphWriter); 6] {
    [
        ("ntriples", RdfFormat::NTriples, |ts| {
            graph::triples_to_ntriples(ts).unwrap()
        }),
        ("turtle", RdfFormat::Turtle, |ts| {
            graph::triples_to_turtle(ts).unwrap()
        }),
        ("rdfxml", RdfFormat::RdfXml, |ts| {
            graph::triples_to_rdfxml(ts).unwrap()
        }),
        (
            "jsonld",
            RdfFormat::JsonLd {
                profile: Default::default(),
            },
            graph::triples_to_jsonld,
        ),
        ("nquads", RdfFormat::NQuads, |ts| {
            serialize::write_nquads(&[(None, ts)])
        }),
        ("trig", RdfFormat::TriG, |ts| {
            serialize::write_trig(&[(None, ts)], &serialize::default_prefixes())
        }),
    ]
}

fn measure(
    name: &str,
    rows: usize,
    unit: &str,
    mut write: impl FnMut() -> String,
    verify: impl Fn(&[u8]) -> check::Check,
) {
    let time = median(|| {
        let start = Instant::now();
        let doc = write();
        let elapsed = start.elapsed();
        verify(doc.as_bytes()).unwrap_or_else(|e| panic!("{name}: {e}"));
        elapsed
    });
    let per_row = time.as_secs_f64() * 1e9 / rows as f64;
    println!("{name}\t{unit}\t{per_row}\t{rows}");
}

fn select_series(
    shape: &str,
    source: &QueryResult,
    name: &str,
    format: QueryResultsFormat,
    mut write: impl FnMut(&QueryResult) -> String,
) {
    measure(
        &format!("write_select_{shape}_{name}_ns_per_row"),
        source.len(),
        "ns/row",
        || write(source),
        |doc| check::select(source, format, doc),
    );
}

fn construct_series(
    triples: &[Triple],
    name: &str,
    format: RdfFormat,
    mut write: impl FnMut(&[Triple]) -> String,
) {
    measure(
        &format!("write_construct_{name}_ns_per_triple"),
        triples.len(),
        "ns/triple",
        || write(triples),
        |doc| check::graph(triples, format, doc),
    );
}

pub fn run() {
    eprintln!("note: SELECT XML and TSV lose base direction; using plain language tags for those two writers");
    let plain = mixed(4096, false);
    let directed = mixed(4096, true);
    let long = table(&["item", "text"], 1024, |i| {
        vec![Some(iri(i).into()), Some(escaped(i).into())]
    });
    let sparse = sparse(4096);
    for (name, format, write) in SELECT {
        let mixed = match format {
            QueryResultsFormat::Xml | QueryResultsFormat::Tsv => &plain,
            _ => &directed,
        };
        for (shape, source) in [("mixed", mixed), ("escaped", &long), ("sparse", &sparse)] {
            select_series(shape, source, name, format, write);
        }
    }
    let triples = construct(1024);
    for (name, format, write) in graph_writers() {
        construct_series(&triples, name, format, write);
    }
}

#[cfg(test)]
mod tests;
