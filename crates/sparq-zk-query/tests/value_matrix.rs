//! Every literal family against every constant, operator and position. The
//! interpreter must answer as the specification does, and no value may cause a
//! refusal. The engine evaluates the rest of each query.
#[path = "support/fixture.rs"]
mod fixture_support;
#[path = "support/operators.rs"]
mod operators;

use fixture_support::{assert_engine_on_graph, dataset, FixtureEncoder};
use sparq_zk_query::{
    capacity::Bounds,
    interp::{evaluate_with_vocabulary, CredentialCells},
    lower::lower,
};
use std::panic::{catch_unwind, AssertUnwindSafe};

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const OPERATORS: [&str; 8] = ["=", "!=", "IN", "NOT IN", "<", "<=", ">", ">="];

/// Valid, ill-typed and out-of-range members of each literal family.
const FAMILIES: &[(&str, &[&str])] = &[
    (
        "string",
        &["", "a", "300", "a\\u0000", "\\uFFFE", "\\uFFFF"],
    ),
    ("boolean", &["true", "0", "maybe"]),
    ("integer", &["1", "300", "9223372036854775808", "abc"]),
    ("byte", &["1", "300", "-1"]),
    ("unsignedByte", &["-1"]),
    ("positiveInteger", &["0"]),
    ("decimal", &["1.0", "1.0000000000000000001", "1e0"]),
    ("float", &["1", "INF", "NaN", "x"]),
    ("double", &["1e0", "NaN", "1e"]),
    (
        "dateTime",
        &[
            "2024-01-01T00:00:00Z",
            "2024-01-01T00:00:00",
            "2024-01-01T09:00:00",
            "2024-01-01T00:00:00.0001Z",
            "2024-13-01T00:00:00Z",
        ],
    ),
    (
        "dateTimeStamp",
        &["2024-01-01T00:00:00Z", "2024-01-01T00:00:00", "now"],
    ),
    (
        "date",
        &[
            "2024-01-01",
            "2024-01-01Z",
            "2024-01-01+01:00",
            "2024-02-30",
        ],
    ),
    ("time", &["12:00:00", "13:00:00", "25:00:00"]),
    ("duration", &["P1D", "PT24H"]),
    ("dayTimeDuration", &["P1D", "PT24H"]),
    ("gYear", &["2024", "02024"]),
    ("hexBinary", &["0a", "0A"]),
    ("anyURI", &["urn:i", "urn:j"]),
];

fn constants() -> Vec<String> {
    let mut terms: Vec<String> = FAMILIES
        .iter()
        .flat_map(|(datatype, values)| {
            values
                .iter()
                .map(move |value| format!("\"{value}\"^^<{XSD}{datatype}>"))
        })
        .collect();
    terms.extend(
        [
            "\"a\"@en",
            "\"b\"@en",
            "\"a\"@fr",
            "\"\"@en",
            "\"a\"^^<urn:dt>",
            "\"b\"^^<urn:dt>",
            "\"a\"^^<urn:other>",
            "<urn:i>",
        ]
        .map(String::from),
    );
    terms
}

fn values() -> Vec<String> {
    let mut terms = constants();
    terms.push("_:b".into());
    terms
}

fn condition(left: &str, op: &str, right: &str) -> String {
    if op.ends_with("IN") {
        format!("⟦{left} {op} ({right})⟧")
    } else {
        format!("⟦{left} {op} {right}⟧")
    }
}

/// Encode each graph once for the whole matrix.
struct Data {
    rdf: String,
    /// `?x` and `?y` of each subject.
    rows: Vec<[String; 2]>,
    graph: sparq_core::Graph,
    cells: Vec<CredentialCells>,
    vocabulary: Vec<oxrdf::Term>,
}

impl Data {
    fn new(rows: Vec<[String; 2]>) -> Self {
        let rdf: String = rows
            .iter()
            .enumerate()
            .map(|(i, [x, y])| format!("<urn:s{i}> <urn:p> {x} .\n<urn:s{i}> <urn:q> {y} .\n"))
            .collect();
        let (cells, vocabulary) = dataset(&rdf);
        Self {
            graph: sparq_core::Graph::load_str(&rdf, "ntriples").unwrap(),
            cells,
            vocabulary,
            rdf,
            rows,
        }
    }
}

/// The query and its form for the engine are the two shapes.
fn agrees(shapes: [&str; 2], bounds: Bounds, graphs: &[Data]) -> Vec<String> {
    let query = &operators::split(shapes[0], &[]).0;
    let plan = match lower(query, bounds) {
        Ok(plan) => plan,
        Err(e) => return vec![format!("refused: {e}: {query}")],
    };
    graphs
        .iter()
        .filter_map(|data| {
            let (cells, rdf) = (&data.cells, &data.rdf);
            let vocabulary = data.vocabulary.clone();
            let trace = match evaluate_with_vocabulary(&plan, cells, &FixtureEncoder, vocabulary) {
                Ok(trace) => trace,
                Err(e) => return Some(format!("evaluation: {e}: {query}\n{rdf}")),
            };
            let subject = |i| format!("<urn:s{i}>");
            let rows = data.rows.iter().enumerate();
            let rows: Vec<_> = rows
                .map(|(i, [x, y])| (subject(i), vec![("x", x.clone()), ("y", y.clone())]))
                .collect();
            let expected = operators::split(shapes[1], &rows).1;
            let same =
                || assert_engine_on_graph(&expected, &data.graph, &trace.result, &FixtureEncoder);
            catch_unwind(AssertUnwindSafe(same))
                .is_err()
                .then(|| format!("answer: {query}\n{rdf}"))
        })
        .collect()
}

fn report(failures: Vec<String>) {
    assert!(
        failures.is_empty(),
        "{} failures\n{}",
        failures.len(),
        failures[..failures.len().min(60)].join("\n")
    );
}

/// `{c}` is the comparison of `?x` with a constant, in either direction.
fn against_constants(shape: &str) {
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 32,
        rows_per_table: 16,
    };
    let graphs: Vec<Data> = values()
        .chunks(12)
        .map(|chunk| {
            chunk
                .iter()
                .map(|x| [x.clone(), "<urn:o>".into()])
                .collect()
        })
        .map(Data::new)
        .collect();
    let mut failures = vec![];
    for constant in constants() {
        for op in OPERATORS {
            for reverse in [false, true] {
                let test = if reverse {
                    condition(&constant, op, "?x")
                } else {
                    condition("?x", op, &constant)
                };
                let query = shape.replace("{c}", &test);
                failures.extend(agrees([&query; 2], bounds, &graphs));
            }
        }
    }
    report(failures);
}

macro_rules! constant_positions {
    ($($name:ident: $shape:expr;)+) => {
        $(#[test] fn $name() { against_constants($shape); })+
    };
}

constant_positions! {
    filter: "SELECT ?s { ?s <urn:p> ?x FILTER({c}) }";
    negated_filter: "SELECT ?s { ?s <urn:p> ?x FILTER(!({c})) }";
    exists: "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { ?s <urn:q> ?o FILTER({c}) } }";
    not_exists: "SELECT ?s { ?s <urn:p> ?x FILTER NOT EXISTS { ?s <urn:q> ?o FILTER({c}) } }";
    optional: "SELECT ?s ?o { ?s <urn:p> ?x OPTIONAL { ?s <urn:q> ?o FILTER({c}) } }";
    binding: "SELECT ?s ?e { ?s <urn:p> ?x BIND(({c}) AS ?e) }";
    having: "SELECT ?s (COUNT(*) AS ?n) { ?s <urn:p> ?x } GROUP BY ?s ?x HAVING({c})";
}

/// `{c}` compares two columns of one row.
#[test]
fn columns() {
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 32,
        rows_per_table: 16,
    };
    let every = values();
    let pairs: Vec<_> = every
        .iter()
        .flat_map(|x| every.iter().map(move |y| [x.clone(), y.clone()]))
        .collect();
    let graphs: Vec<Data> = pairs
        .chunks(16)
        .map(|chunk| Data::new(chunk.to_vec()))
        .collect();
    let mut failures = vec![];
    for op in OPERATORS {
        let test = condition("?x", op, "?y");
        for shape in [
            "SELECT ?s { ?s <urn:p> ?x . ?s <urn:q> ?y FILTER({c}) }",
            "SELECT ?s ?e { ?s <urn:p> ?x . ?s <urn:q> ?y BIND(({c}) AS ?e) }",
            "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { ?s <urn:q> ?y FILTER({c}) } }",
            "SELECT ?s { ?s <urn:p> ?x FILTER NOT EXISTS { ?s <urn:q> ?y FILTER(?s = <urn:none> || {c}) } }",
            "SELECT ?s ?y { ?s <urn:p> ?x OPTIONAL { ?s <urn:q> ?y FILTER({c}) } }",
            "SELECT ?s { ?s <urn:p> ?x . ?s <urn:q> ?y } GROUP BY ?s HAVING({m})",
        ] {
            if shape.contains("{m}") && op.ends_with("IN") {
                continue;
            }
            // Each group has one row, whose terms are the extrema.
            let extrema = format!("MAX(?x) {op} MIN(?y)");
            let query = shape.replace("{c}", &test).replace("{m}", &extrema);
            let row = test.replace('⟦', "⟦1 ≡ ");
            let expected = shape.replace("{c}", &test).replace("{m}", &row);
            failures.extend(agrees([&query, &expected], bounds, &graphs));
        }
    }
    report(failures);
}
