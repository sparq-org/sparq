#![cfg(feature = "canonical-answers")]

use oxrdf::vocab::xsd;
use oxrdf::{Literal, NamedNode, NamedNodeRef, Term};
use sparq_core::Graph;
use sparq_engine::{
    ask_with_budget, query_with_budget, FunctionRegistry, PreparedQuery, QueryBudget,
};

const PREFIX: &str = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";
const MIXED: &str = r#""2020-01-02"^^xsd:date = "2020-01-02Z"^^xsd:date"#;

fn canonical() -> QueryBudget {
    QueryBudget {
        canonical_answers: true,
        ..Default::default()
    }
}

type Row = Vec<Option<Term>>;

fn run(graph: &Graph, query: &str, budget: &QueryBudget) -> Vec<Row> {
    query_with_budget(graph, &format!("{PREFIX}{query}"), budget)
        .unwrap_or_else(|e| panic!("{query}: {e}"))
        .rows
}

fn typed(s: &str, dt: NamedNodeRef<'_>) -> Option<Term> {
    Some(Literal::new_typed_literal(s, dt).into())
}

fn boolean(v: bool) -> Option<Term> {
    Some(Literal::from(v).into())
}

fn int(v: i64) -> Option<Term> {
    Some(Literal::from(v).into())
}

fn iri(s: &str) -> Option<Term> {
    Some(NamedNode::new(s).unwrap().into())
}

fn cases() -> [(NamedNodeRef<'static>, &'static str, [&'static str; 3]); 2] {
    [
        (
            xsd::DATE,
            "2020-01-02",
            ["2020-01-02+01:00", "2020-01-02Z", "2020-01-02-01:00"],
        ),
        (
            xsd::DATE_TIME,
            "2020-01-02T00:00:00.0000001",
            [
                "2020-01-02T00:00:00.00000009Z",
                "2020-01-02T01:00:00.00000010+01:00",
                "2020-01-01T23:00:00.00000011-01:00",
            ],
        ),
    ]
}

#[test]
fn mixed_timezones_in_expressions_and_membership() {
    let graph = Graph::load_str("", "nt").unwrap();
    for (dt, floating, zoned) in cases() {
        for (i, z) in zoned.into_iter().enumerate() {
            let query = format!(
                r#"SELECT (?a = ?b AS ?eq) (?a != ?b AS ?ne)
                (?a < ?b AS ?lt) (?a > ?b AS ?gt) (?a <= ?b AS ?le) (?a >= ?b AS ?ge)
                (?a IN (?b) AS ?member) (?b NOT IN (?a) AS ?other)
                (sameTerm(?a, ?b) AS ?same) (TZ(?a) AS ?zone) (TIMEZONE(?a) AS ?duration) ?a ?b
                WHERE {{ VALUES (?a ?b) {{ ("{floating}"^^{dt} "{z}"^^{dt}) }} }}"#
            );
            let tail = [
                boolean(false),
                if dt == xsd::DATE_TIME {
                    typed("", xsd::STRING)
                } else {
                    None
                },
                None,
                typed(floating, dt),
                typed(z, dt),
            ];
            let mut expected = [
                i == 1,
                i != 1,
                i == 2,
                i == 0,
                i >= 1,
                i <= 1,
                i == 1,
                i != 1,
            ]
            .map(boolean)
            .to_vec();
            expected.extend(tail.clone());
            assert_eq!(run(&graph, &query, &canonical()), [expected], "{query}");
            let mut old = vec![None; 8];
            old.extend(tail);
            if cfg!(feature = "sep-0002") {
                // SPARQL 1.1 has TZ for xsd:dateTime only.
                old[9] = typed("", xsd::STRING);
            }
            assert_eq!(
                run(&graph, &query, &QueryBudget::default()),
                [old],
                "{query}"
            );
        }
    }
}

#[test]
fn filters_scans_comparison_joins_and_ask_use_the_same_instants() {
    for (dt, floating, zoned) in cases() {
        let mut data = format!(r#"<urn:s> <urn:left> "{floating}"^^{dt} ."#);
        for (i, z) in zoned.iter().enumerate() {
            data.push_str(&format!(
                r#"
                <urn:r{i}> <urn:right> "{z}"^^{dt} ."#
            ));
        }
        for compressed in [false, true] {
            let graph = Graph::load_str(&data, "turtle").unwrap();
            let graph = if compressed {
                graph.into_compressed()
            } else {
                graph
            };
            let key = format!(r#""{floating}"^^{dt}"#);
            for (op, reverse, indices) in [
                ("=", "=", &[1][..]),
                ("!=", "!=", &[0, 2]),
                ("<", ">", &[0]),
                (">", "<", &[2]),
                ("<=", ">=", &[0, 1]),
                (">=", "<=", &[1, 2]),
            ] {
                let expected: Vec<Row> = indices
                    .iter()
                    .map(|i| vec![iri(&format!("urn:r{i}"))])
                    .collect();
                for body in [
                    format!("?r <urn:right> ?z FILTER(?z {op} {key})"),
                    format!("?r <urn:right> ?z FILTER({key} {reverse} ?z)"),
                    format!("?r <urn:right> ?z . ?s <urn:left> ?x FILTER(?z {op} ?x)"),
                    format!(
                        "?r <urn:right> ?z FILTER EXISTS {{ ?s <urn:left> ?x FILTER(?z {op} ?x) }}"
                    ),
                ] {
                    let q = format!("SELECT ?r WHERE {{ {body} }} ORDER BY ?r");
                    assert_eq!(
                        run(&graph, &q, &canonical()),
                        expected,
                        "{q}, compressed={compressed}"
                    );
                    assert!(run(&graph, &q, &QueryBudget::default()).is_empty(), "{q}");
                    let ask = format!("{PREFIX}ASK {{ {body} }}");
                    assert!(
                        ask_with_budget(&graph, &ask, &canonical()).unwrap(),
                        "{ask}"
                    );
                    assert!(!sparq_engine::ask(&graph, &ask).unwrap(), "{ask}");
                }
            }
            let q = "SELECT ?r ?s WHERE { ?r <urn:right> ?z OPTIONAL { ?s <urn:left> ?x FILTER(?x = ?z) } } ORDER BY ?r";
            assert_eq!(
                run(&graph, q, &canonical()),
                [
                    vec![iri("urn:r0"), None],
                    vec![iri("urn:r1"), iri("urn:s")],
                    vec![iri("urn:r2"), None],
                ]
            );
        }
    }
}

#[test]
fn extrema_break_ties_by_term_and_skip_unbound() {
    for (dt, floating, zoned) in cases() {
        let data = format!(
            r#"
            <urn:s> <urn:p> "{}"^^{dt}, "{floating}"^^{dt}, "{}"^^{dt}, "{}"^^{dt} .
            <urn:t> <urn:p> "{floating}"^^{dt}, "{}"^^{dt} ."#,
            zoned[2], zoned[0], zoned[1], zoned[1]
        );
        let graph = Graph::load_str(&data, "turtle").unwrap();
        let query = "SELECT ?s (MIN(?v) AS ?min) (MAX(?v) AS ?max) WHERE { ?s <urn:p> ?v } GROUP BY ?s ORDER BY ?s";
        assert_eq!(
            run(&graph, query, &canonical()),
            [
                vec![iri("urn:s"), typed(zoned[0], dt), typed(zoned[2], dt)],
                vec![iri("urn:t"), typed(floating, dt), typed(zoned[1], dt)],
            ]
        );
        let q = format!(
            r#"SELECT (MIN(?v) AS ?min) (MAX(?v) AS ?max) WHERE {{
            VALUES ?v {{ "{}"^^{dt} UNDEF "{floating}"^^{dt} }} }}"#,
            zoned[1]
        );
        assert_eq!(
            run(&graph, &q, &canonical()),
            [vec![typed(floating, dt), typed(zoned[1], dt)]]
        );
    }
    let graph = Graph::load_str("", "nt").unwrap();
    for (values, least, greatest) in [
        (
            r#"true "1"^^xsd:boolean"#,
            typed("1", xsd::BOOLEAN),
            boolean(true),
        ),
        (r#"1 "01"^^xsd:integer"#, typed("01", xsd::INTEGER), int(1)),
        (
            r#""bad"^^xsd:int false "x" -10 "NaN"^^xsd:double"#,
            int(-10),
            typed("bad", xsd::INT),
        ),
        (r#""2"^^xsd:integer "10"^^xsd:integer"#, int(2), int(10)),
        (
            r#""z"@en "a"@fr"#,
            Some(
                Literal::new_language_tagged_literal("a", "fr")
                    .unwrap()
                    .into(),
            ),
            Some(
                Literal::new_language_tagged_literal("z", "en")
                    .unwrap()
                    .into(),
            ),
        ),
    ] {
        let q = format!(
            "SELECT (MIN(?v) AS ?min) (MAX(?v) AS ?max) WHERE {{ VALUES ?v {{ {values} }} }}"
        );
        // A computed argument follows the same order as a stored one.
        let computed = q.replace("(?v)", "(COALESCE(?v))");
        for q in [q, computed] {
            assert_eq!(
                run(&graph, &q, &canonical()),
                [vec![least.clone(), greatest.clone()]],
                "{q}"
            );
        }
    }
}

#[test]
fn value_equality_does_not_replace_identity() {
    let graph = Graph::load_str("", "nt").unwrap();
    let a = r#""2020-01-02"^^xsd:date"#;
    let b = r#""2020-01-02Z"^^xsd:date"#;
    let both = format!("VALUES ?v {{ {a} {b} {a} }}");
    let expected = [
        vec![typed("2020-01-02", xsd::DATE)],
        vec![typed("2020-01-02Z", xsd::DATE)],
    ];
    let q = format!("SELECT DISTINCT ?v {{ {both} }} ORDER BY DESC(?v)");
    assert_eq!(run(&graph, &q, &canonical()), expected);
    assert_eq!(
        run(&graph, &q, &QueryBudget::default()),
        [expected[1].clone(), expected[0].clone()]
    );
    let q = format!("SELECT ?v (COUNT(*) AS ?n) {{ {both} }} GROUP BY ?v ORDER BY ?v");
    assert_eq!(
        run(&graph, &q, &canonical()),
        [
            vec![typed("2020-01-02", xsd::DATE), int(2)],
            vec![typed("2020-01-02Z", xsd::DATE), int(1)]
        ]
    );
    let q = format!("SELECT ?v {{ VALUES ?v {{ {a} }} VALUES ?v {{ {b} }} }}");
    assert!(run(&graph, &q, &canonical()).is_empty());
    let q = format!("SELECT ?v {{ {both} MINUS {{ VALUES ?v {{ {a} }} }} }}");
    assert_eq!(run(&graph, &q, &canonical()), [expected[1].clone()]);
}

#[test]
fn recursive_triple_comparisons_and_unrecognized_datatypes() {
    let graph = Graph::load_str("", "nt").unwrap();
    let query = r#"SELECT (?a = ?b AS ?eq) (?a IN (?b) AS ?in) (?n = ?n AS ?nan)
        (?stamp = ?date AS ?st) (?stamp < ?date AS ?lt) (?stamp = ?stamp AS ?self)
        ("a"^^xsd:token = "b"^^xsd:token AS ?token)
        WHERE {
          BIND(TRIPLE(<urn:s>, <urn:p>, "2020-01-02"^^xsd:date) AS ?a)
          BIND(TRIPLE(<urn:s>, <urn:p>, "2020-01-02Z"^^xsd:date) AS ?b)
          BIND(TRIPLE(<urn:s>, <urn:p>, TRIPLE(<urn:s>, <urn:p>, "NaN"^^xsd:double)) AS ?n)
          BIND("2020-01-02T00:00:00Z"^^xsd:dateTimeStamp AS ?stamp)
          BIND("2020-01-02T00:00:00Z"^^xsd:dateTime AS ?date)
        }"#;
    assert_eq!(
        run(&graph, query, &canonical()),
        [vec![
            boolean(true),
            boolean(true),
            boolean(false),
            None,
            None,
            boolean(true),
            None
        ]]
    );
    // An ill-formed literal has no value, so it isn't known to differ from a number.
    let query = r#"SELECT ("x"^^xsd:dateTime = 1 AS ?time) ("x"^^xsd:date = 1 AS ?day)
        ("2020-01-02"^^xsd:date = 1 AS ?known) {}"#;
    assert_eq!(run(&graph, query, &canonical()), [vec![None, None, boolean(false)]]);
}

/// A stored term is not equal to itself only because it is stored once.
#[test]
fn a_stored_triple_term_with_nan() {
    let data = r#"<urn:s> <urn:p> <<( <urn:s> <urn:p> "NaN"^^<http://www.w3.org/2001/XMLSchema#double> )>> ."#;
    let graph = Graph::load_str(data, "nt").unwrap();
    let query = "SELECT (?o = ?o AS ?eq) (?o != ?o AS ?ne) { ?s ?p ?o }";
    assert_eq!(run(&graph, query, &canonical()), [vec![boolean(false), boolean(true)]]);
    assert_eq!(run(&graph, query, &QueryBudget::default()), [vec![boolean(true), boolean(false)]]);
}

#[test]
fn nested_calls_restore_the_callers_rules() {
    let graph = Graph::load_str("", "nt").unwrap();
    let mut registry = FunctionRegistry::new();
    registry.register("urn:nested", |_| {
        let graph = Graph::load_str("", "nt").unwrap();
        let ask = format!("{PREFIX}ASK {{ FILTER({MIXED}) }}");
        assert!(!sparq_engine::ask(&graph, &ask).unwrap());
        assert!(ask_with_budget(&graph, &ask, &canonical()).unwrap());
        Ok(Literal::from(true).into())
    });
    let query = format!("{PREFIX}SELECT (<urn:nested>() AS ?nested) ({MIXED} AS ?eq) WHERE {{}}");
    for budget in [canonical(), QueryBudget::unlimited()] {
        let rows =
            sparq_engine::query_with_functions_and_budget(&graph, &query, &registry, &budget)
                .unwrap()
                .rows;
        assert_eq!(
            rows,
            [vec![
                boolean(true),
                if budget.canonical_answers {
                    boolean(true)
                } else {
                    None
                }
            ]]
        );
    }
}

#[test]
fn prepared_query_keeps_the_choice_at_execution_time() {
    let graph = Graph::load_str("", "nt").unwrap();
    let prepared =
        PreparedQuery::parse(&format!("{PREFIX}SELECT ({MIXED} AS ?eq) WHERE {{}}")).unwrap();
    for (budget, value) in [
        (QueryBudget::default(), None),
        (canonical(), boolean(true)),
        (QueryBudget::default(), None),
    ] {
        assert_eq!(
            sparq_engine::query_prepared_with_budget(&graph, &prepared, &budget)
                .unwrap()
                .rows,
            [vec![value]]
        );
    }
}

#[cfg(feature = "result-cache")]
#[test]
fn cache_separates_identical_queries_with_different_rules() {
    let graph = Graph::load_str("", "nt").unwrap();
    let query =
        PreparedQuery::parse(&format!("{PREFIX}SELECT ({MIXED} AS ?eq) WHERE {{}}")).unwrap();
    let cache = sparq_engine::ResultCache::new(2);
    for _ in 0..2 {
        for (budget, value) in [(canonical(), boolean(true)), (QueryBudget::default(), None)] {
            let answer = cache
                .get_or_eval_prepared(&graph, &query, 7, &budget)
                .unwrap();
            assert_eq!(answer.rows, [vec![value]]);
        }
    }
    let stats = cache.stats();
    assert_eq!((stats.entries, stats.hits, stats.misses), (2, 2, 2));
}

#[cfg(feature = "window-functions")]
#[test]
fn window_order_peers_and_extrema_share_the_rules() {
    let graph = Graph::load_str("", "nt").unwrap();
    let q = format!(
        r#"{PREFIX}SELECT ?v
        (RANK() OVER (ORDER BY ?v) AS ?rank)
        (DENSE_RANK() OVER (ORDER BY ?v) AS ?dense)
        (MIN(?v) OVER (ORDER BY ?v RANGE BETWEEN CURRENT ROW AND CURRENT ROW) AS ?min)
        (MAX(?v) OVER (ORDER BY ?v RANGE BETWEEN CURRENT ROW AND CURRENT ROW) AS ?max)
        WHERE {{ VALUES ?v {{ "2020-01-02Z"^^xsd:date "2020-01-02"^^xsd:date true }} }}"#
    );
    let rows = sparq_engine::query_over_with_budget(&graph, &q, &canonical())
        .unwrap()
        .rows;
    let z = typed("2020-01-02Z", xsd::DATE);
    let local = typed("2020-01-02", xsd::DATE);
    assert_eq!(
        rows,
        [
            vec![z.clone(), int(2), int(2), local.clone(), z.clone()],
            vec![local.clone(), int(2), int(2), local, z],
            vec![boolean(true), int(1), int(1), boolean(true), boolean(true)],
        ]
    );
}

#[test]
fn comparison_preserves_explicit_evaluation_limits() {
    let graph = Graph::load_str("", "nt").unwrap();
    let q = r#"SELECT (?v = "100000000000000000000-01-01Z"^^xsd:date AS ?eq)
        { VALUES ?v { "100000000000000000000-01-01"^^xsd:date } }"#;
    assert_eq!(run(&graph, q, &canonical()), [vec![boolean(true)]]);
    let budget = QueryBudget {
        temporal_year_range: Some((-9999, 9999)),
        ..canonical()
    };
    let err = query_with_budget(&graph, &format!("{PREFIX}{q}"), &budget).unwrap_err();
    assert!(err.contains("temporal-year"), "{err}");

    let budget = QueryBudget {
        strict_numeric_capacity: true,
        ..canonical()
    };
    let q = "SELECT ?v WHERE { VALUES ?v { 1111111111111111111111111111111111111111111111111111 2 } } ORDER BY ?v";
    let rows = run(&graph, q, &budget);
    assert_eq!(
        rows,
        [
            vec![int(2)],
            vec![typed(
                "1111111111111111111111111111111111111111111111111111",
                xsd::INTEGER
            )]
        ]
    );
}
