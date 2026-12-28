use oxrdf::{Literal, NamedNode, Term};
use sparq_zk_query::{
    interp::{Cell, CredentialCells, EncodeTerm, Word},
    Error,
};

/// The fixed credential-suite encoder also drives the operator fixtures.
pub struct FixtureEncoder;
impl EncodeTerm for FixtureEncoder {
    fn encode(&self, term: &Term) -> Result<Cell, Error> {
        sparq_zk_query::credential::SuiteEncoder.encode(term)
    }
}

pub fn iri(s: &str) -> Term {
    NamedNode::new(s).unwrap().into()
}
#[allow(dead_code)]
pub fn integer(n: i64) -> Term {
    Literal::new_typed_literal(
        n.to_string(),
        NamedNode::new("http://www.w3.org/2001/XMLSchema#integer").unwrap(),
    )
    .into()
}
pub fn quad(s: &Term, p: &Term, o: &Term) -> [Cell; 4] {
    let enc = FixtureEncoder;
    [
        enc.encode(s).unwrap(),
        enc.encode(p).unwrap(),
        enc.encode(o).unwrap(),
        Cell::default(),
    ]
}
#[allow(dead_code)]
pub fn fixture() -> Vec<CredentialCells> {
    vec![CredentialCells {
        quads: vec![
            quad(&iri("urn:a"), &iri("urn:p"), &integer(1)),
            quad(&iri("urn:b"), &iri("urn:p"), &integer(2)),
        ],
    }]
}

#[allow(dead_code)]
pub fn dataset(rdf: &str) -> (Vec<CredentialCells>, Vec<Term>) {
    let mut quads = vec![];
    let mut vocabulary = vec![];
    for triple in oxttl::NTriplesParser::new().for_reader(rdf.as_bytes()) {
        let triple = triple.unwrap();
        let s: Term = triple.subject.into();
        let p: Term = triple.predicate.into();
        let o = triple.object;
        let mut q = quad(&s, &p, &o);
        for c in &mut q {
            if c.kind == 2 {
                c.scope = 1;
            }
        }
        quads.push(q);
        vocabulary.extend([s, p, o]);
    }
    (vec![CredentialCells { quads }], vocabulary)
}

#[allow(dead_code)]
pub fn generated_dataset(mut seed: u64) -> (String, Vec<CredentialCells>, Vec<Term>) {
    let mut random = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) % 5
    };
    let mut rdf = String::new();
    for i in 0..4 {
        let n = random() as i64 - 2;
        rdf.push_str(&format!("<urn:s{i}> <urn:p> \"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n<urn:s{i}> <urn:q> <urn:group{}> .\n",random()%2));
    }
    let (credentials, vocabulary) = dataset(&rdf);
    (rdf, credentials, vocabulary)
}

#[allow(dead_code)]
pub const DIFFERENTIAL_QUERIES: &[&str] = &[
    "ASK {VALUES ?x {0} FILTER(?x)}",
    "ASK {VALUES ?x {1} FILTER(?x)}",
    "ASK {VALUES ?x {false} FILTER(?x)}",
    "ASK {VALUES ?x {true} FILTER(?x)}",
    "ASK {VALUES ?x {\"\"} FILTER(?x)}",
    "ASK {VALUES ?x {\"x\"} FILTER(?x)}",
    "SELECT ?s ?x WHERE {?s <urn:p> ?x}",
    "SELECT ?x WHERE {?s <urn:p> ?x}",
    "SELECT DISTINCT ?x WHERE {?s <urn:p> ?x}",
    "SELECT ?s WHERE {?s <urn:p> ?x FILTER(?x >= -1 && ?x < 2)}",
    "SELECT ?s WHERE {?s <urn:p> ?x FILTER(?x IN (-2,0,2))}",
    "SELECT ?s WHERE {?s <urn:p> ?x VALUES ?x {-1 1 UNDEF}}",
    "SELECT ?s WHERE {?s <urn:p> ?x . ?s <urn:q> ?y}",
    "SELECT ?s WHERE {?s <urn:p> ?x . ?s <urn:p> ?x}",
    "ASK {?s <urn:p> ?x FILTER(?x > 5)}",
    "ASK {?s <urn:p> ?x}",
    "ASK {?s <urn:p> ?s}",
    "SELECT ?s WHERE {?s <urn:p> ?x} LIMIT 0",
];

/// Compare released RDF rows in sequence for queries with no unresolved ties.
#[allow(dead_code)]
pub fn assert_engine_sequence(query: &str, rdf: &str, answer: &sparq_zk_query::answer::Answer) {
    let graph = sparq_core::Graph::load_str(rdf, "ntriples").unwrap();
    assert_engine_sequence_on_graph(query, &graph, answer);
}

#[allow(dead_code)]
pub fn assert_engine_sequence_on_graph(
    query: &str,
    graph: &sparq_core::Graph,
    answer: &sparq_zk_query::answer::Answer,
) {
    let expected = sparq_engine::query(graph, query).unwrap();
    let sparq_zk_query::answer::Answer::Select { rows, .. } = answer else {
        panic!("expected SELECT");
    };
    assert_eq!(rows, &expected.rows, "{query}");
}

#[allow(dead_code)]
pub fn assert_engine(query: &str, rdf: &str, actual: &sparq_zk_query::interp::ResultValue) {
    assert_engine_with_encoder(query, rdf, actual, &FixtureEncoder)
}
#[allow(dead_code)]
pub fn assert_engine_with_encoder(
    query: &str,
    rdf: &str,
    actual: &sparq_zk_query::interp::ResultValue,
    encoder: &impl EncodeTerm,
) {
    let graph = sparq_core::Graph::load_str(rdf, "ntriples").unwrap();
    assert_engine_on_graph(query, &graph, actual, encoder);
}

#[allow(dead_code)]
pub fn assert_engine_graph(query: &str, rdf: &str, actual: &sparq_zk_query::answer::Answer) {
    let graph = sparq_core::Graph::load_str(rdf, "ntriples").unwrap();
    let quads = sparq_engine::construct(&graph, query)
        .unwrap()
        .into_iter()
        .map(|t| t.in_graph(oxrdf::GraphName::DefaultGraph))
        .collect::<Vec<_>>();
    let ntriples =
        sparq_canon::canonicalize_quads_appendix_a_with::<sha2::Sha256>(&quads, None).unwrap();
    assert_eq!(
        actual,
        &sparq_zk_query::answer::Answer::Construct { ntriples },
        "{query}"
    );
}

pub fn assert_engine_on_graph(
    query: &str,
    graph: &sparq_core::Graph,
    actual: &sparq_zk_query::interp::ResultValue,
    encoder: &impl EncodeTerm,
) {
    use sparq_zk_query::interp::ResultValue;
    let expected: serde_json::Value =
        serde_json::from_str(&sparq_engine::query_json(graph, query).unwrap()).unwrap();
    match actual {
        ResultValue::Construct(_) => panic!("compare the released graph with the graph oracle"),
        ResultValue::Ask(value) => {
            assert_eq!(Some(*value), expected["boolean"].as_bool(), "{query}")
        }
        ResultValue::Select { variables, rows } => {
            let mut expected_rows = vec![];
            for row in expected["results"]["bindings"].as_array().unwrap() {
                let mut cells = vec![];
                for variable in variables {
                    let b = &row[variable];
                    let term = match b["type"].as_str() {
                        None => None,
                        Some("uri") => Some(iri(b["value"].as_str().unwrap())),
                        Some("bnode") => Some(
                            oxrdf::BlankNode::new(b["value"].as_str().unwrap())
                                .unwrap()
                                .into(),
                        ),
                        Some("literal" | "typed-literal") => {
                            Some(if let Some(lang) = b["xml:lang"].as_str() {
                                Literal::new_language_tagged_literal(
                                    b["value"].as_str().unwrap(),
                                    lang,
                                )
                                .unwrap()
                                .into()
                            } else {
                                Literal::new_typed_literal(
                                    b["value"].as_str().unwrap(),
                                    NamedNode::new(
                                        b["datatype"]
                                            .as_str()
                                            .unwrap_or("http://www.w3.org/2001/XMLSchema#string"),
                                    )
                                    .unwrap(),
                                )
                                .into()
                            })
                        }
                        other => panic!("binding type {other:?}"),
                    };
                    cells.push(
                        term.as_ref()
                            .map_or_else(Cell::default, |t| encoder.encode(t).unwrap())
                            .into(),
                    );
                }
                expected_rows.push(cells);
            }
            let mut actual_rows: Vec<Vec<_>> = rows
                .iter()
                .map(|r| r.iter().copied().map(Binding::from).collect())
                .collect();
            actual_rows.sort();
            expected_rows.sort();
            assert!(
                actual_rows == expected_rows
                    || (actual_rows.len() == expected_rows.len()
                        && expected_rows
                            .iter()
                            .flatten()
                            .any(|cell| matches!(cell, Binding::Blank(_)))
                        && match_rows(&expected_rows, &mut actual_rows, &mut vec![])),
                "{query}\nengine: {expected_rows:?}\ninterpreter: {actual_rows:?}"
            );
        }
    }
}

/// Change one filter's cardinality independently of the answer and request.
#[allow(dead_code)]
pub fn assert_filter_controls(
    prover: &sparq_zk_compose::driver::ProgramProver,
    plan: &sparq_zk_query::plan::Plan,
    trace: &sparq_zk_query::interp::Trace,
    honest: &str,
    render: impl Fn(&sparq_zk_query::interp::Trace, u8) -> String,
) {
    use sparq_zk_query::{plan::Operator, plan_closed::ClosedOperator};
    let (filter, node) = plan
        .nodes()
        .iter()
        .enumerate()
        .filter(|(_, n)| matches!(n.operator, Operator::Closed(ClosedOperator::Filter { .. })))
        .max_by_key(|(i, _)| trace.tables[*i].rows.len())
        .unwrap();
    let mut changed = trace.clone();
    let rows = &mut changed.tables[filter].rows;
    if rows.pop().is_none() {
        rows.push(vec![Cell::default(); node.output.variables.len()]);
    }
    assert_execution_refused(
        prover,
        &render(&changed, 7),
        "altered_filter",
        "operator length",
    );
    assert_result_refused(prover, trace, |changed| render(changed, 7));
    assert_digest_refused(prover, honest, &render(trace, 8));
}

#[allow(dead_code)]
pub fn assert_result_refused(
    prover: &sparq_zk_compose::driver::ProgramProver,
    trace: &sparq_zk_query::interp::Trace,
    render: impl Fn(&sparq_zk_query::interp::Trace) -> String,
) {
    use sparq_zk_query::interp::ResultValue;
    let mut changed = trace.clone();
    let diagnostic = match &mut changed.result {
        ResultValue::Construct(rows) => {
            if rows.pop().is_some() {
                "CONSTRUCT missing triple"
            } else {
                rows.push(vec![FixtureEncoder.encode(&iri("urn:extra")).unwrap(); 3]);
                "CONSTRUCT extra triple"
            }
        }
        ResultValue::Ask(value) => {
            *value = !*value;
            "ASK result"
        }
        ResultValue::Select { variables, rows } if rows.is_empty() => {
            rows.push(vec![Cell::default(); variables.len()]);
            "operator length"
        }
        ResultValue::Select { variables, rows } if variables.is_empty() => {
            rows.pop();
            "operator length"
        }
        ResultValue::Select { variables, rows } => {
            let row = rows.len() - 1;
            let columns = variables.len();
            let replacements = ["urn:altered-result", "urn:alternative-result"]
                .map(|label| FixtureEncoder.encode(&iri(label)).unwrap());
            for column in 0..columns {
                let mut changed = trace.clone();
                let ResultValue::Select { rows, .. } = &mut changed.result else {
                    unreachable!()
                };
                let original = rows[row][column];
                rows[row][column] = *replacements
                    .iter()
                    .find(|cell| !cell.same_term(original))
                    .unwrap();
                rows.sort_by_key(|row| {
                    row.iter()
                        .map(|c| (c.bound, c.enc, c.kind, c.scope))
                        .collect::<Vec<_>>()
                });
                // Rebind each changed public answer with the honest operator tables.
                let input = render(&changed);
                let tag = format!("altered_result_{row}_{column}");
                assert_execution_refused(prover, &input, &tag, "canonical permutation");
            }
            return;
        }
    };
    // Rebind the new public answer, leaving every operator table unchanged.
    let input = render(&changed);
    assert_execution_refused(prover, &input, "altered_result", diagnostic);
}

#[allow(dead_code)]
pub fn assert_digest_refused(
    prover: &sparq_zk_compose::driver::ProgramProver,
    input: &str,
    alternate: &str,
) {
    fn binding(toml: &str) -> &str {
        toml.lines()
            .find(|line| line.starts_with("statement_binding = "))
            .unwrap()
    }
    assert_ne!(binding(input), binding(alternate));
    // Keep the alternate request's derived graph names and reuse the original binding.
    let changed = alternate.replacen(binding(alternate), binding(input), 1);
    assert_execution_refused(prover, &changed, "altered_digest", "statement binding");
}

#[allow(dead_code)]
pub fn assert_execution_refused(
    prover: &sparq_zk_compose::driver::ProgramProver,
    input: &str,
    tag: &str,
    diagnostic: &str,
) {
    use sparq_zk_compose::driver::DriverError;
    let error = prover.execute(input, tag).unwrap_err();
    assert!(
        matches!(&error, DriverError::Tool { tool, stderr } if tool == "nargo execute" && stderr.contains(diagnostic)),
        "expected {diagnostic:?}: {error}"
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Binding {
    Unbound,
    Ground(u8, Word),
    Blank(Word),
}

impl From<Cell> for Binding {
    fn from(cell: Cell) -> Self {
        match (cell.bound, cell.kind) {
            (false, _) => Self::Unbound,
            (true, 2) => Self::Blank(cell.enc),
            (true, kind) => Self::Ground(kind, cell.enc),
        }
    }
}

// Pair each solution occurrence once, carrying the same bijection through the bag.
fn match_rows(
    expected: &[Vec<Binding>],
    actual: &mut [Vec<Binding>],
    labels: &mut Vec<(Word, Word)>,
) -> bool {
    let Some((row, rest)) = expected.split_first() else {
        return actual.is_empty();
    };
    for index in 0..actual.len() {
        let saved = labels.len();
        let candidate = &actual[index];
        if row.len() == candidate.len()
            && row.iter().zip(candidate).all(|(&e, &a)| match (e, a) {
                (Binding::Blank(e), Binding::Blank(a)) => {
                    if let Some(&pair) = labels.iter().find(|&&(l, r)| l == e || r == a) {
                        pair == (e, a)
                    } else {
                        labels.push((e, a));
                        true
                    }
                }
                _ => e == a,
            })
        {
            actual.swap(0, index);
            if match_rows(rest, &mut actual[1..], labels) {
                return true;
            }
            actual.swap(0, index);
        }
        labels.truncate(saved);
    }
    false
}

#[test]
fn result_bags_keep_blank_node_identity_across_rows_and_columns() {
    let [a, b, x, y] = [1, 2, 3, 4].map(|n| Binding::Blank([n; 32]));
    let expected = [vec![a, b], vec![b, a], vec![a, a], vec![a, a]];
    let mut actual = [vec![y, x], vec![x, y], vec![x, x], vec![x, x]];
    assert!(match_rows(&expected, &mut actual, &mut vec![]));
    let mut split_label = [vec![x, y], vec![y, x], vec![x, x], vec![y, y]];
    assert!(!match_rows(&expected, &mut split_label, &mut vec![]));
    let mut merged_labels = [vec![x, x], vec![x, x], vec![x, x], vec![x, x]];
    assert!(!match_rows(&expected, &mut merged_labels, &mut vec![]));
}

#[allow(dead_code)]
pub struct Workspace(pub std::path::PathBuf, tempfile::TempDir);
#[allow(dead_code)]
impl Workspace {
    pub fn new(package: &sparq_zk_query::codegen::Package) -> Self {
        let directory = tempfile::Builder::new()
            .prefix("sparq_query_execution_")
            .tempdir()
            .unwrap();
        let root = directory.path();
        for (name, source) in &package.files {
            let p = root.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, source).unwrap();
        }
        let core = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../zk")
            .canonicalize()
            .unwrap();
        std::os::unix::fs::symlink(core, root.join("zk")).unwrap();
        Self(root.to_owned(), directory)
    }
}

#[allow(dead_code)]
pub struct N0Case {
    pub name: &'static str,
    pub query: &'static str,
    pub sources: Vec<String>,
}
#[allow(dead_code)]
pub fn n0_cases() -> Vec<N0Case> {
    let numeric="<urn:a> <urn:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n<urn:b> <urn:p> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n";
    let linked = "<urn:a> <urn:q> <urn:g> .\n<urn:b> <urn:q> <urn:h> .\n";
    let decimals="<urn:a> <urn:p> \"1.25\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n<urn:b> <urn:p> \"2.5\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n";
    let dates="<urn:a> <urn:p> \"2024-01-01\"^^<http://www.w3.org/2001/XMLSchema#date> .\n<urn:b> <urn:p> \"2024-02-01\"^^<http://www.w3.org/2001/XMLSchema#date> .\n";
    vec![
        N0Case{name:"bgp", query:"SELECT ?s ?x WHERE {?s <urn:p> ?x}",sources:vec![numeric.into()]},
        N0Case{name:"join-one-credential",query:"SELECT ?s WHERE {?s <urn:p> ?x . ?s <urn:q> ?y}",sources:vec![format!("{numeric}{linked}")]},
        N0Case{name:"join-two-credentials",query:"SELECT ?s WHERE {?s <urn:p> ?x . ?s <urn:q> ?y}",sources:vec![numeric.into(),linked.into()]},
        N0Case{name:"integer-range",query:"SELECT ?s WHERE {?s <urn:p> ?x FILTER(?x >= 1 && ?x < 2)}",sources:vec![numeric.into()]},
        N0Case{name:"decimal-range",query:"SELECT ?s WHERE {?s <urn:p> ?x FILTER(?x >= 1.25 && ?x < 2.5)}",sources:vec![decimals.into()]},
        N0Case{name:"date-range",query:"PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT ?s WHERE {?s <urn:p> ?x FILTER(?x >= \"2024-01-01\"^^xsd:date && ?x < \"2024-02-01\"^^xsd:date)}",sources:vec![dates.into()]},
        N0Case{name:"membership",query:"SELECT ?s WHERE {?s <urn:p> ?x FILTER(?x IN (1,3))}",sources:vec![numeric.into()]},
        N0Case{name:"values",query:"SELECT ?s WHERE {?s <urn:p> ?x VALUES ?x {1 UNDEF}}",sources:vec![numeric.into()]},
        N0Case{name:"projection-bag",query:"SELECT ?p WHERE {?s ?p ?o}",sources:vec![numeric.into()]},
        N0Case{name:"distinct",query:"SELECT DISTINCT ?p WHERE {?s ?p ?o}",sources:vec![numeric.into()]},
        N0Case{name:"slice",query:"SELECT ?s WHERE {?s <urn:p> ?x} LIMIT 1 OFFSET 1",sources:vec![numeric.into()]},
        N0Case{name:"ask-true",query:"ASK {?s <urn:p> ?x}",sources:vec![numeric.into()]},
        N0Case{name:"ask-false",query:"ASK {?s <urn:p> ?x FILTER(?x > 8)}",sources:vec![numeric.into()]},
    ]
}

#[allow(dead_code)]
/// The answer of the specification and the one of the engine, which reports an
/// error for `=` between two kinds of values and gives a value to a string
/// with an excluded code point.
pub fn mixed_string_queries() -> Vec<(String, bool, bool)> {
    let mut cases = vec![];
    for lhs in [
        "\"a\"",
        "\"a-long-string-with-the-same-prefix-and-an-extra-suffix\"",
    ] {
        for (rhs, engine) in [
            ("\"a\"@en", true),
            ("1", false),
            (
                "\"2026-11-13\"^^<http://www.w3.org/2001/XMLSchema#date>",
                false,
            ),
            ("true", false),
            ("<urn:a>", true),
        ] {
            for (left, right) in [(lhs, rhs), (rhs, lhs)] {
                let query = format!("ASK {{ FILTER(!({left} = {right})) }}");
                cases.push((query, true, engine));
            }
        }
    }
    for (lhs, rhs, engine) in [
        (r#""a\u0000""#, r#""a""#, true),
        (r#""\u0000""#, r#""\u0000""#, false),
        (r#""\u0000""#, r#""""#, true),
        (r#""a\u0000""#, r#""a\u0000b""#, true),
        (
            "\"same-prefix-that-is-long-enough-to-have-a-suffix-a\"",
            "\"same-prefix-that-is-long-enough-to-have-a-suffix-b\"",
            true,
        ),
        ("\"a\"@en", "\"a\"@en", false),
        ("\"a\"@en", "\"a\"@fr", true),
    ] {
        let query = format!("ASK {{ FILTER(!({lhs} = {rhs})) }}");
        cases.push((query, engine && !lhs.contains("\\u0000"), engine));
    }
    cases
}

#[allow(dead_code)]
pub const LANGUAGE_FILTERS: [&str; 5] = [
    "?x != 1",
    "?x NOT IN (2)",
    r#"! (?x = "a")"#,
    r#"! (?x IN (1, "a"))"#,
    r#"! (?x = 1 && ?x = "a")"#,
];
