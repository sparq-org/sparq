//! Planning rules that are stated in the query plan format: what a captured
//! BIND stores, what a slice keeps, and which bytes a set of bounds gives.
#[path = "support/authenticated.rs"]
mod authenticated;
#[path = "support/fixture.rs"]
mod fixture_support;
mod support;

use fixture_support as fixtures;
use fixtures::{assert_engine, dataset, iri, FixtureEncoder};
use sparq_zk_compose::driver::ProgramProver;
use sparq_zk_query::{
    capacity::Bounds,
    codegen::generate_suite_fixture,
    credential::assemble_dataset,
    interp::{
        evaluate_dataset, evaluate_with_vocabulary, Cell, Dataset, EncodeTerm, ResultValue, Trace,
    },
    lower::lower,
    plan::{CanonicalOrder, Operator, Plan, Slot},
    plan_closed::ClosedOperator,
    Error,
};

const PREFIX: &str = "PREFIX : <urn:> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>";
const BOUNDS: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 4,
    rows_per_table: 4,
};

fn data(rdf: &str) -> Dataset {
    let (cells, vocabulary) = dataset(rdf);
    let issuer = FixtureEncoder.encode(&iri("urn:issuer")).unwrap();
    assemble_dataset(&cells, &[issuer], [7; 32])
        .unwrap()
        .with_vocabulary(vocabulary)
}

/// The one credential graph holds the triples of the default graph, so the
/// engine evaluates the same query without the graph clause.
fn engine_query(query: &str) -> String {
    query.replace("GRAPH ?g ", "")
}

fn evaluated(query: &str, bounds: Bounds, rdf: &str) -> Result<(Plan, Dataset, Trace), Error> {
    let plan = lower(&format!("{PREFIX} {query}"), bounds)?;
    generate_suite_fixture(&plan)?;
    let data = data(rdf);
    let trace = evaluate_dataset(&plan, &data, &FixtureEncoder)?;
    Ok((plan, data, trace))
}

fn agrees(query: &str, rdf: &str) -> (Plan, Dataset, Trace) {
    agrees_with(query, &engine_query(query), rdf)
}

/// The engine evaluates `expected`, which differs from the query only for a
/// documented deviation.
fn agrees_with(query: &str, expected: &str, rdf: &str) -> (Plan, Dataset, Trace) {
    let (plan, data, trace) =
        evaluated(query, BOUNDS, rdf).unwrap_or_else(|e| panic!("{query}: {e}"));
    assert_engine(&format!("{PREFIX} {expected}"), rdf, &trace.result);
    (plan, data, trace)
}

const NUMBERS: &str = "<urn:a> <urn:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
<urn:a> <urn:q> \"3\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
<urn:b> <urn:p> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n";

/// Expressions of a captured BIND. `?y` is bound inside, `?z` outside.
const CAPTURED: &[(&str, &[&str])] = &[
    ("2 + 2.5", &["4.5", "true"]),
    ("5 - 2 - 1", &["2", "4", "true"]),
    ("8 / 4 / 2", &["1.0", "4.0", "true"]),
    ("-(2 - 5)", &["3", "true"]),
    ("+(2)", &["2", "true"]),
    ("1 / 0", &["true", "false"]),
    ("IF(true, 5, 6)", &["5", "6", "true"]),
    ("IF(1 = 2, \"a\", \"b\")", &["\"b\"", "true"]),
    ("IF(1 = 1, false, true)", &["false", "true"]),
    ("COALESCE(1/0, 7)", &["7", "true"]),
    ("COALESCE(\"a\", \"b\")", &["\"a\"", "true"]),
    ("COALESCE(IF(1/0, 1, 2), <urn:k>)", &["<urn:k>", "true"]),
    ("STRLEN(\"abc\")", &["3", "true"]),
    ("4.5", &["4.5", "true"]),
    ("2 + 2 = 4", &["true", "4"]),
    ("!(2 + 2)", &["false", "true"]),
    ("?y", &["1", "true"]),
    ("?z", &["3", "true"]),
    ("STRLEN(?y)", &["1", "true"]),
    ("STRLEN(STR(?z))", &["1", "true"]),
    ("-?y", &["-1", "true"]),
    ("+?z", &["3", "true"]),
    ("?y + 1", &["2", "true"]),
    ("?y + ?z", &["4", "true"]),
    ("?z - 1", &["2", "true"]),
    ("?z / 2", &["1.5", "true"]),
    ("?y * ?z", &["3", "true"]),
    ("?none + 1", &["1", "true"]),
    ("?y + 1 = 2", &["true", "false"]),
    ("?z = 3", &["true", "false"]),
    ("?y < ?z", &["true", "false"]),
    ("IF(?y = 1, 5, 6)", &["5", "6", "true"]),
    ("IF(?z = 3, 5, 6)", &["5", "6", "true"]),
    ("IF(?z = ?y, 5, 6)", &["5", "6", "true"]),
    ("IF(?z = 3, true, false)", &["true", "false"]),
    ("IF(?y = 1, ?y + 1, 6)", &["2", "6", "true"]),
    ("COALESCE(?z, 5)", &["3", "5", "true"]),
    ("COALESCE(?none, 5)", &["5", "true"]),
    ("COALESCE(?y + 1, 5)", &["2", "5", "true"]),
    ("STR(?z)", &["\"3\"", "true"]),
    ("xsd:decimal(?z)", &["3.0", "true"]),
    ("CONCAT(\"a\", \"b\")", &["\"ab\"", "true"]),
    ("ISIRI(?s)", &["true", "false"]),
    ("BOUND(?y) && ?z = 3", &["true", "false"]),
];

/// Where the BIND stands, with whether the plan evaluates it with a capture.
const PLACES: &[&str] = &[
    "ASK { ?s :q ?z FILTER EXISTS { ?s :p ?y BIND({e} AS ?w) FILTER({c}) } }",
    "ASK { ?s :q ?z FILTER NOT EXISTS { ?s :p ?y BIND({e} AS ?w) FILTER({c}) } }",
    "ASK { ?s :q ?z FILTER EXISTS { ?s :p ?y FILTER EXISTS { ?s :q ?z BIND({e} AS ?w) FILTER({c}) } } }",
    "ASK { ?s :q ?z FILTER EXISTS { VALUES ?y { 1 2 } BIND({e} AS ?w) FILTER({c}) } }",
    "ASK { ?s :q ?z FILTER EXISTS { GRAPH ?g { ?s :p ?y BIND({e} AS ?w) FILTER({c}) } } }",
    "SELECT ?w { GRAPH ?g { ?s :p ?y MINUS { ?s :r ?y } BIND({e} AS ?w) } }",
    "SELECT ?y ?w { GRAPH ?g { ?s :p ?y OPTIONAL { ?s :q ?z } BIND({e} AS ?w) } }",
];

#[test]
fn captured_bind_stores_the_value_or_is_refused() {
    let mut accepted = std::collections::BTreeSet::new();
    let mut failures = vec![];
    for place in PLACES {
        for (e, constants) in CAPTURED {
            for c in constants.iter() {
                if !place.contains("{c}") && *c != constants[0] {
                    continue;
                }
                let query = place.replace("{e}", e).replace("{c}", &format!("?w = {c}"));
                let (_, _, trace) = match evaluated(&query, BOUNDS, NUMBERS) {
                    Ok(outcome) => outcome,
                    Err(Error::Unsupported(_) | Error::Capacity(_)) => continue,
                    Err(e) => panic!("{query}: {e}"),
                };
                accepted.insert((*place, *e));
                let text = format!("{PREFIX} {}", engine_query(&query));
                if std::panic::catch_unwind(|| assert_engine(&text, NUMBERS, &trace.result))
                    .is_err()
                {
                    failures.push(query);
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // Every value without a variable is a constant of the plan.
    for place in PLACES {
        for (e, _) in CAPTURED.iter().filter(|(e, _)| !e.contains('?')) {
            assert!(accepted.contains(&(*place, *e)), "refused {e}: {place}");
        }
    }
    let outside = |e: &str| !accepted.contains(&(PLACES[0], e));
    assert!(outside("?y + 1") && outside("?z - 1") && outside("-?y"));
    for e in ["IF(?z = 3, 5, 6)", "COALESCE(?z, 5)", "?y < ?z", "?z"] {
        assert!(!outside(e), "{e}");
    }
}

/// A tree over concatenated columns of a length beyond one comparison key.
#[test]
fn a_bound_tree_over_concatenations_reads_every_byte() {
    let shared = "a".repeat(80);
    for (left, right) in [("x", "y"), ("y", "x"), ("x", "x"), ("", "x")] {
        let rdf = format!(
            "<urn:a> <urn:p> \"{shared}{left}\" .\n<urn:a> <urn:q> \"{shared}{right}\" .\n"
        );
        let columns = "{ SELECT (GROUP_CONCAT(?v) AS ?c) { ?s :p ?v } } \
                       { SELECT (GROUP_CONCAT(?w) AS ?d) { ?s :q ?w } }";
        for tree in [
            "!(?c < ?d)",
            "?c < ?d && ?c <= ?d",
            "?c < ?d || ?c > ?d",
            "!(?c >= ?d) && ?c != ?d",
        ] {
            agrees(
                &format!("SELECT ?b {{ {columns} BIND({tree} AS ?b) }}"),
                &rdf,
            );
            agrees(&format!("SELECT ({tree} AS ?b) {{ {columns} }}"), &rdf);
            agrees(&format!("ASK {{ {columns} FILTER({tree}) }}"), &rdf);
            agrees(
                &format!(
                    "SELECT ?n {{ {columns} OPTIONAL {{ VALUES ?n {{ 1 }} FILTER({tree}) }} }}"
                ),
                &rdf,
            );
        }
    }
}

/// SUM or AVG over an operand that can be unbound. The engine skips an unbound
/// variable, so it evaluates the operand as a value that is a number or a
/// string, after a test for an AVG without any value.
const TOTALS: &[(&str, &str)] = &[
    ("?q", "?s :p ?p OPTIONAL { ?s :q ?q }"),
    ("DISTINCT ?q", "?s :p ?p OPTIONAL { ?s :q ?q }"),
    ("?q", "?s :p ?p OPTIONAL { ?s :q ?q } FILTER(BOUND(?q))"),
    ("?q", "?s :p ?p OPTIONAL { ?s :none ?q }"),
    ("?none", "?s :p ?p"),
    ("?none", "?s :none ?p"),
    ("?p", "?s :none ?p"),
    ("?p", "?s :p ?p"),
    ("?q + 1", "?s :p ?p OPTIONAL { ?s :q ?q }"),
    ("COALESCE(?q, ?q)", "?s :p ?p OPTIONAL { ?s :q ?q }"),
    ("COALESCE(?q, 5)", "?s :p ?p OPTIONAL { ?s :q ?q }"),
    ("IF(BOUND(?q), ?q, ?none)", "?s :p ?p OPTIONAL { ?s :q ?q }"),
    ("IF(BOUND(?q), ?p, 7)", "?s :p ?p OPTIONAL { ?s :q ?q }"),
    ("?s", "?s :p ?p"),
    ("?v", "VALUES ?v { 1 UNDEF 2 }"),
    ("?v", "VALUES ?v { 1.5 UNDEF 2 }"),
    ("DISTINCT ?v", "VALUES ?v { 1.5 1.5 2 }"),
    ("?v", "VALUES ?v { 1.5 \"a\" }"),
    ("?v", "VALUES ?v { UNDEF UNDEF }"),
    ("?v + 1", "VALUES ?v { 1 UNDEF }"),
    ("COALESCE(?v, 4)", "VALUES ?v { 1 UNDEF }"),
    ("?v", "VALUES ?v { }"),
];

#[test]
fn a_total_over_an_unbound_operand_has_no_value() {
    for (operand, body) in TOTALS {
        let (distinct, value) = match operand.strip_prefix("DISTINCT ") {
            Some(value) => ("DISTINCT ", value),
            None => ("", *operand),
        };
        for name in ["SUM", "AVG"] {
            let select = |total: &str| format!("SELECT ({total} AS ?t) {{ {body} }}");
            let mut expected = format!("{name}({distinct}IF(isNumeric({value}), {value}, \"\"))");
            if name == "AVG" {
                expected = format!("IF(COUNT({value}) = 0, 0, {expected})");
            }
            agrees_with(
                &select(&format!("{name}({distinct}{value})")),
                &select(&expected),
                NUMBERS,
            );
        }
    }
    // An unbound operand is an error of its own group alone.
    let by_subject = |sum: &str| {
        format!("SELECT ?s ({sum} AS ?t) (COUNT(?q) AS ?n) {{ ?s :p ?p OPTIONAL {{ ?s :q ?q }} }} GROUP BY ?s")
    };
    let (_, _, trace) = agrees_with(
        &by_subject("SUM(?q)"),
        &by_subject("SUM(IF(isNumeric(?q), ?q, \"\"))"),
        NUMBERS,
    );
    let bound = |rows: &[Vec<Cell>]| rows.iter().filter(|row| row[1].bound).count();
    let ResultValue::Select { rows, .. } = &trace.result else {
        panic!("SELECT")
    };
    assert_eq!((rows.len(), bound(rows)), (2, 1));
    // MIN has no value either. The engine skips the unbound rows.
    let minimum =
        |min: &str| format!("SELECT ({min} AS ?t) {{ ?s :p ?p OPTIONAL {{ ?s :q ?q }} }}");
    agrees_with(
        &minimum("MIN(?q)"),
        &minimum("IF(COUNT(?q) = COUNT(*), MIN(?q), ABS(\"\"))"),
        NUMBERS,
    );
    // The other aggregates skip an unbound variable, as the engine does.
    for aggregate in ["COUNT(?q)", "MAX(?q)", "SAMPLE(?q)"] {
        agrees(
            &format!("SELECT ({aggregate} AS ?t) {{ ?s :p ?p OPTIONAL {{ ?s :q ?q }} }}"),
            NUMBERS,
        );
    }
}

fn bytes(query: &str, bounds: Bounds) -> Vec<u8> {
    lower(&format!("{PREFIX} {query}"), bounds)
        .unwrap_or_else(|e| panic!("{query}: {e}"))
        .canonical_bytes()
}

#[test]
fn reduced_is_distinct_at_every_level() {
    let repeated =
        "<urn:a> <urn:p> <urn:x> .\n<urn:a> <urn:p> <urn:y> .\n<urn:b> <urn:p> <urn:x> .\n";
    for query in [
        "SELECT REDUCED ?s { ?s :p ?o }",
        "SELECT REDUCED ?s { ?s :p ?o } LIMIT 2",
        "SELECT REDUCED ?s { ?s :p ?o } ORDER BY ?s OFFSET 1",
        "SELECT REDUCED ?s { ?s :p ?o } ORDER BY ?s",
        "SELECT REDUCED ?s { ?s :p ?o } ORDER BY DESC(?s) LIMIT 2",
        "SELECT (COUNT(*) AS ?n) { { SELECT REDUCED ?s { ?s :p ?o } } }",
        "SELECT (COUNT(*) AS ?n) { { SELECT REDUCED ?s { ?s :p ?o } LIMIT 3 } }",
        "SELECT (COUNT(*) AS ?n) { { SELECT REDUCED ?s { ?s :p ?o } ORDER BY ?s LIMIT 3 } }",
        "SELECT ?s ?z { ?s :p :y { SELECT REDUCED ?z { ?z :p ?o } } }",
        "ASK { FILTER EXISTS { SELECT REDUCED ?s { ?s :p ?o } OFFSET 1 } }",
        "ASK { FILTER EXISTS { SELECT REDUCED ?s { ?s :p ?o } OFFSET 2 } }",
    ] {
        let distinct = query.replace("REDUCED", "DISTINCT");
        assert_eq!(bytes(query, BOUNDS), bytes(&distinct, BOUNDS), "{query}");
        agrees_with(query, &distinct, repeated);
    }
    let graph = "CONSTRUCT { ?s :p _:b } { SELECT REDUCED ?s { ?s :p ?o } }";
    let distinct = graph.replace("REDUCED", "DISTINCT");
    assert_eq!(bytes(graph, BOUNDS), bytes(&distinct, BOUNDS));
}

#[test]
fn names_that_the_query_does_not_give_come_from_their_position() {
    let queries = [
        "SELECT (COUNT(*) + SUM(?x) AS ?a) (MAX(?x) - MIN(?x) AS ?b) { ?s :p ?x }",
        "SELECT (SUM(?x) / COUNT(?x) AS ?a) { VALUES ?x { 1 2 3 } } HAVING(SUM(?x) > COUNT(?x))",
        "SELECT (COUNT(*) AS ?n) { ?s :p ?x } GROUP BY (?x + 1) STR(?s) ABS(?x)",
        "SELECT ?m { ?s :p ?x { SELECT (MIN(?y) * MAX(?y) AS ?m) { ?t :p ?y } GROUP BY STR(?t) } }",
        "SELECT ?t { ?t :p ?y } GROUP BY ?t ABS(?y) HAVING(SUM(?y) > 1 && COUNT(*) = 1)",
    ];
    for query in queries {
        let first = bytes(query, BOUNDS);
        for _ in 0..8 {
            assert_eq!(first, bytes(query, BOUNDS), "{query}");
        }
        agrees(query, NUMBERS);
    }
    // The names of the query do not take part.
    let renamed = queries[0]
        .replace("?x", "?0")
        .replace("?a", "?_1")
        .replace("?b", "?internal");
    assert_eq!(bytes(queries[0], BOUNDS), bytes(&renamed, BOUNDS));
    // A hexadecimal alias of a grouping key stays visible.
    agrees(
        "SELECT ?abc (COUNT(*) AS ?n) { ?s :p ?x } GROUP BY (?x + 1 AS ?abc)",
        NUMBERS,
    );
}

#[test]
fn constant_and_variable_chains_associate_to_the_left() {
    for (chain, terms, value) in [
        ("{0} - {1} - {2}", ["5", "2", "1"], "2"),
        ("{0} / {1} / {2}", ["8", "4", "2"], "1"),
        ("{0} - {1} + {2}", ["5", "2", "1"], "4"),
        ("{0} / {1} * {2}", ["8", "4", "2"], "4"),
        ("{0} - ({1} - {2})", ["5", "2", "1"], "4"),
    ] {
        let fill = |operands: [&str; 3]| {
            (0..3).fold(chain.to_owned(), |text, i| {
                text.replace(&format!("{{{i}}}"), operands[i])
            })
        };
        let constant = fill(terms);
        let [a, b, c] = terms;
        let private = [a, b, c]
            .iter()
            .zip(["p", "q", "r"])
            .map(|(n, p)| {
                format!("<urn:a> <urn:{p}> \"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n")
            })
            .collect::<String>();
        let holds = |query: String| {
            let (_, _, trace) = agrees(&query, &private);
            assert_eq!(trace.result, ResultValue::Ask(true), "{query}");
        };
        holds(format!("ASK {{ FILTER({constant} = {value}) }}"));
        holds(format!(
            "ASK {{ VALUES (?a ?b ?c) {{ ({a} {b} {c}) }} FILTER({} = {value}) }}",
            fill(["?a", "?b", "?c"])
        ));
        let body = "?s :p ?a . ?s :q ?b . ?s :r ?c";
        holds(format!(
            "ASK {{ {body} FILTER({} = {value}) }}",
            fill(["?a", "?b", "?c"])
        ));
        agrees(
            &format!(
                "SELECT ?s ({} = {value} AS ?v) {{ {body} }}",
                fill(["?a", "?b", "?c"])
            ),
            &private,
        );
    }
}

/// One signed credential, its honest trace and the program of the query.
struct Live {
    query: String,
    plan: Plan,
    credential: sparq_zk_query::credential::Credential,
    trace: Trace,
    prover: ProgramProver,
    _workspace: fixtures::Workspace,
}

impl Live {
    fn honest(query: &str, expected: &str, rdf: &str) -> Self {
        let (plan, ..) = agrees_with(query, expected, rdf);
        let credential = authenticated::sign(rdf, 0);
        let cells = credential
            .cells_with_profile(0, plan.opening_profile())
            .unwrap();
        let trace =
            evaluate_with_vocabulary(&plan, &[cells], &FixtureEncoder, dataset(rdf).1).unwrap();
        let package = generate_suite_fixture(&plan).unwrap();
        let workspace = fixtures::Workspace::new(&package);
        let prover = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let live = Self {
            query: query.into(),
            plan,
            credential,
            trace,
            prover,
            _workspace: workspace,
        };
        live.prover
            .execute(&live.render(&live.trace), "honest")
            .unwrap_or_else(|e| panic!("{query}: {e}"));
        live
    }

    fn render(&self, trace: &Trace) -> String {
        sparq_zk_query::witness::prover_toml_suite_fixture(
            &self.plan,
            std::slice::from_ref(&self.credential),
            trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root(),
        )
        .unwrap()
    }

    fn refused(&self, trace: &Trace, diagnostic: &str) {
        fixtures::assert_execution_refused(
            &self.prover,
            &self.render(trace),
            "altered",
            diagnostic,
        );
        eprintln!("Refused {diagnostic:?} for {}", self.query);
    }

    /// Carry another value of one column through every table and the answer.
    fn claims(&self, column: &str, value: Cell, diagnostic: &str) {
        let mut changed = self.trace.clone();
        let names = self.plan.variable_names();
        let target = names.iter().position(|name| name == column).unwrap() as u32;
        // An aggregate reaches its name through a renamed column.
        let alias = self
            .plan
            .nodes()
            .iter()
            .find_map(|node| match node.operator {
                Operator::Closed(ClosedOperator::Extend {
                    variable,
                    value: Slot::Variable(source),
                    ..
                }) if variable == target => Some(source),
                _ => None,
            });
        for (table, node) in changed.tables.iter_mut().zip(self.plan.nodes()) {
            for (i, &v) in node.output.variables.iter().enumerate() {
                if v == target || Some(v) == alias {
                    table.rows.iter_mut().for_each(|row| row[i] = value);
                }
            }
        }
        let ResultValue::Select { variables, rows } = &mut changed.result else {
            panic!("SELECT")
        };
        let i = variables.iter().position(|name| name == column).unwrap();
        // A released term has no comparison key.
        let released = Cell {
            key: [0; 32],
            key_class: 0,
            ..value
        };
        rows.iter_mut().for_each(|row| row[i] = released);
        assert_ne!(changed.result, self.trace.result);
        self.refused(&changed, diagnostic);
    }

    /// The same tables with a different ASK answer.
    fn flips(&self) {
        let mut changed = self.trace.clone();
        let ResultValue::Ask(value) = &mut changed.result else {
            panic!("ASK")
        };
        *value = !*value;
        self.refused(&changed, "ASK result");
    }
}

fn same(query: &str, rdf: &str) -> Live {
    Live::honest(query, query, rdf)
}

fn integer(n: i64) -> Cell {
    FixtureEncoder.encode(&fixtures::integer(n)).unwrap()
}

fn boolean(b: bool) -> Cell {
    let term = oxrdf::Literal::from(b).into();
    FixtureEncoder.encode(&term).unwrap()
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn captured_bind_witness_controls() {
    let Some(gate) = support::gate("captured_bind_witness_controls", &["nargo", "bb"]) else {
        return;
    };
    for (e, value) in [("IF(true, 5, 6)", "5"), ("5 - 2 - 1", "2")] {
        same(
            &format!("ASK {{ ?s :q ?z FILTER EXISTS {{ ?s :p ?y BIND({e} AS ?w) FILTER(?w = {value}) }} }}"),
            NUMBERS,
        )
        .flips();
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn unbound_total_and_reduced_witness_controls() {
    let Some(gate) = support::gate(
        "unbound_total_and_reduced_witness_controls",
        &["nargo", "bb"],
    ) else {
        return;
    };
    // The credential binds ?q in one of the two rows.
    let total = |argument: &str| {
        format!("SELECT (SUM({argument}) AS ?t) {{ ?s :p ?p OPTIONAL {{ ?s :q ?q }} }}")
    };
    let expected = total("IF(isNumeric(?q), ?q, \"\")");
    Live::honest(&total("?q"), &expected, NUMBERS).claims("t", integer(3), "aggregate value");
    let minimum = |min: &str| total("?q").replace("SUM(?q)", min);
    let expected = minimum("IF(COUNT(?q) = COUNT(*), MIN(?q), ABS(\"\"))");
    Live::honest(&minimum("MIN(?q)"), &expected, NUMBERS).claims(
        "t",
        integer(3),
        "aggregate value",
    );
    let reduced = "SELECT (COUNT(*) AS ?n) { { SELECT REDUCED ?z { ?s ?z ?o } } }";
    let distinct = reduced.replace("REDUCED", "DISTINCT");
    Live::honest(reduced, &distinct, NUMBERS).claims("n", integer(3), "aggregate value");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn released_window_witness_controls() {
    let Some(gate) = support::gate("released_window_witness_controls", &["nargo", "bb"]) else {
        return;
    };
    let window = same(
        "SELECT DISTINCT ?ok ?p ?s { ?s :p ?p BIND(?p >= 2 AS ?ok) } ORDER BY DESC(?p) LIMIT 1",
        NUMBERS,
    );
    assert_eq!(window.plan.result_schema().order, CanonicalOrder::Sequence);
    // The circuit keeps a computed column that it sorts and cuts with its row.
    assert_eq!(window.plan.result_schema().variables.len(), 3);
    window.claims("p", integer(1), "");
    same(
        "SELECT DISTINCT ?ok ?p { ?s :p ?p BIND(?p >= 2 AS ?ok) } LIMIT 3",
        NUMBERS,
    )
    .claims("p", integer(1), "");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn text_column_witness_controls() {
    let Some(gate) = support::gate("text_column_witness_controls", &["nargo", "bb"]) else {
        return;
    };
    let long = "a".repeat(40);
    let texts = format!("<urn:a> <urn:p> \"{long}x\" .\n<urn:a> <urn:q> \"{long}y\" .\n");
    same(
        "SELECT (!(?c < ?d) AS ?b) { { SELECT (GROUP_CONCAT(?v) AS ?c) { ?s :p ?v } } \
         { SELECT (GROUP_CONCAT(?w) AS ?d) { ?s :q ?w } } }",
        &texts,
    )
    .claims("b", boolean(true), "");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn regex_column_witness_controls() {
    let Some(gate) = support::gate("regex_column_witness_controls", &["nargo", "bb"]) else {
        return;
    };
    same(
        "SELECT ?s (REGEX(?o, \"^b+\", \"i\") AS ?hit) { ?s :p ?o }",
        "<urn:a> <urn:p> \"Bb\" .\n",
    )
    .claims("hit", boolean(false), "");
    support::complete(gate);
}
