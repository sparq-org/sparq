use super::*;
use oxrdf::Literal;
use sparq_engine::{query_with_budget, QueryBudget};

const XSD: &str = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";
const LOCAL: &str = "'2024-01-01T00:00:00'^^xsd:dateTime";
const ZONED: &str = "'2023-12-31T18:30:00-05:30'^^xsd:dateTime";

fn canonical(query: &str) -> sparq_engine::QueryResult {
    query_with_budget(
        &sparq_core::Graph::new(),
        &labelled(query),
        &QueryBudget {
            canonical_answers: true,
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("{e}: {query}"))
}

// The signed name keeps all input rows and forces a private core. A
// completely closed query cannot use the verifier's public suffix.
const MASK: &str = "FILTER EXISTS { <urn:driver> <https://schema.org/name> ?name }";

fn with_tail(query: &str) -> Relation {
    let r = req(query, 1);
    let report = r.explain();
    assert!(report.public_tail, "{report:?} {query}");
    evaluate(&r, &[&imported(1, &[], false)])
}

// LICENCE3 lowers the projection into the circuit. A wide schema folds
// the same closed SELECT. Compare both with a signed core and public tail.
fn three_paths(values: &str, projection: &str) -> Select {
    let query = |mask: &str| {
        format!("{XSD}SELECT ?a ?b {projection} {{ VALUES (?a ?b) {{ {values} }} {mask} }}")
    };
    let closed = query("");
    let tail = query(MASK);
    let expected = canonical(&closed);
    let run = |source: &str, schema, folded| {
        let mut report = ResourceReport::default();
        let program = crate::plan::Program::compile(source, 1, 256, schema, &mut report)
            .unwrap_or_else(|e| panic!("{e:?} {:?} {source}", report.first_failure));
        assert_eq!(
            (report.public_projection, report.public_tail),
            (folded, false),
            "{source}"
        );
        let (_, release) = program.evaluate_public().unwrap();
        let answer = release.select.unwrap();
        assert_eq!(bag(&answer.rows), bag(&expected.rows), "{source}");
        assert_eq!(
            program.release(Some(answer.clone())).unwrap().words,
            release.words
        );
        answer
    };
    let circuit = run(&closed, columns::SCHEMA, false);
    assert_eq!(circuit, run(&closed, columns::WIDE_SCHEMA, true));
    let p = with_tail(&tail);
    let program = p.statement.shape.program.as_ref().unwrap();
    let release = p.statement.release;
    assert_eq!(Some(&circuit), release.select.as_ref());
    assert_eq!(
        program.release(Some(circuit.clone())).unwrap().words,
        release.words
    );
    circuit
}

#[test]
fn mixed_zones_compare_by_instant_on_all_three_paths() {
    let values = [
        ZONED,
        "'2024-01-01T00:00:00.001Z'^^xsd:dateTime",
        "'2023-12-31T23:59:59.999Z'^^xsd:dateTime",
        "'2024-01-01T14:00:00Z'^^xsd:dateTime",
        "'2023-12-31T10:00:00Z'^^xsd:dateTime",
    ]
    .map(|z| format!("({LOCAL} {z}) ({z} {LOCAL})"))
    .join(" ");
    let answer = three_paths(
        &values,
        "
        (?a = ?b AS ?eq) (?a != ?b AS ?ne) (?a < ?b AS ?lt) (?a > ?b AS ?gt)
        (?a <= ?b AS ?le) (?a >= ?b AS ?ge) (sameTerm(?a, ?b) AS ?same)
        (?a IN (1, ?b) AS ?hit) (?a NOT IN (?b) AS ?miss)
        (IF(?a = ?b, 1, 0) AS ?i) (COALESCE(?a < ?b, 'error') AS ?c)
        (COALESCE(?a IN (TIMEZONE(?b), ?b), 'error') AS ?afterError)",
    );
    assert_eq!(answer.rows.len(), 10);
    let boolean = |b| Some(Term::from(Literal::from(b)));
    for row in &answer.rows {
        assert!(row.iter().all(Option::is_some));
        assert_eq!(row[8], boolean(false));
        assert_eq!(row[2], row[9]);
        assert_eq!(row[3], row[10]);
        assert_eq!(row[4], row[12]);
        // A match takes precedence over the error in the first IN item.
        let expected = if row[2] == boolean(true) {
            boolean(true)
        } else {
            Some(Literal::from("error").into())
        };
        assert_eq!(row[13], expected);
    }
    assert_eq!(
        answer.rows.iter().filter(|r| r[2] == boolean(true)).count(),
        2
    );
}

#[test]
fn every_literal_class_on_all_three_paths() {
    let terms = [
        "1",
        "1.0",
        "'1'",
        "'a long plain string'",
        "'1'@en",
        "'a long tagged string'@en",
        "true",
        LOCAL,
        ZONED,
        "'2024-01-01'^^xsd:date",
        "'PT0S'^^xsd:dayTimeDuration",
        "'PT1H'^^xsd:dayTimeDuration",
        "'a'^^<urn:other>",
        "'b'^^<urn:other>",
        "<urn:resource>",
    ];
    for left in terms.chunks(3) {
        let values = left
            .iter()
            .flat_map(|a| terms.map(|b| format!("({a} {b})")))
            .collect::<String>();
        let answer = three_paths(&values, "(?a = ?b AS ?eq) (?a != ?b AS ?ne)");
        assert_eq!(answer.rows.len(), left.len() * terms.len());
        for row in &answer.rows {
            assert_eq!(row[2].is_some(), row[3].is_some());
            if row[2].is_some() {
                assert_ne!(row[2], row[3]);
            }
        }
    }
}

#[test]
fn timezone_results_are_unrecognized_literals_on_all_three_paths() {
    let values = format!(
        "({LOCAL} {ZONED}) ({ZONED} {ZONED}) ({ZONED} '2024-01-01T00:00:00Z'^^xsd:dateTime)"
    );
    let answer = three_paths(
        &values,
        "
        (TIMEZONE(?a) AS ?offset)
        (TIMEZONE(?a) = TIMEZONE(?b) AS ?eq)
        (TIMEZONE(?a) != TIMEZONE(?b) AS ?ne)
        (TIMEZONE(?a) = 'x'@en AS ?tag)
        (TIMEZONE(?a) = <urn:resource> AS ?iri)
        (COALESCE(TIMEZONE(?a) = TIMEZONE(?b), 'error') AS ?fallback)",
    );
    assert_eq!(answer.rows.len(), 3);
    assert_eq!(answer.rows.iter().filter(|r| r[3].is_some()).count(), 1);
    assert!(answer.rows.iter().all(|r| r[5].is_none()));
    assert_eq!(answer.rows.iter().filter(|r| r[6].is_some()).count(), 2);
}

fn dated_rows() -> Credential {
    domains::signed(
        r#"<urn:a> <urn:payments:category> "2024-01-01T00:00:00"^^<http://www.w3.org/2001/XMLSchema#dateTime> .
<urn:b> <urn:payments:category> "2023-12-31T18:30:00-05:30"^^<http://www.w3.org/2001/XMLSchema#dateTime> .
"#,
    )
}

#[test]
fn mixed_zone_filters_keep_lexical_identity_and_groups() {
    let doc = dated_rows();
    let wallet = Imported::import(&doc).unwrap();
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    for (query, count) in [
        (format!("SELECT ?d (COUNT(*) AS ?n) {{ ?s :category ?d }} GROUP BY ?d HAVING (?d = {ZONED})"), 2),
        (format!("SELECT ?s ?hit {{ ?s :category ?d OPTIONAL {{ VALUES ?hit {{ true }} FILTER(?d IN ({ZONED})) }} }}"), 2),
        (format!("SELECT ?s {{ ?s :category ?d FILTER EXISTS {{ VALUES ?t {{ {LOCAL} }} FILTER(?t = ?d) }} }}"), 2),
        (format!("SELECT ?s {{ ?s :category ?d FILTER NOT EXISTS {{ VALUES ?t {{ {LOCAL} }} FILTER(?t < ?d) }} }}"), 2),
        (format!("SELECT DISTINCT ?d {{ ?s :category ?d FILTER(?d = {LOCAL} && ?d != true) }}"), 2),
        (format!("SELECT ?d {{ ?s :category ?d FILTER(?d = {LOCAL} && !sameTerm(?d, {LOCAL})) }}"), 1),
        // A join tests the term even though an equality filter would match both.
        (format!("SELECT ?s {{ ?s :category ?d VALUES ?d {{ {LOCAL} }} }}"), 1),
    ] {
        let r = req(&format!("{XSD}{query}"), 1);
        let p = evaluate(&r, &[&wallet]);
        compare_expressions(&r, &graph, &p);
        let rows = &p.statement.release.select.as_ref().unwrap().rows;
        assert_eq!(rows.len(), count, "{query}");
        assert!(rows.iter().flatten().all(Option::is_some), "{query}");
        assert!(valid(&local(r.shape().unwrap()), p), "{query}");
    }
}

#[test]
fn a_mixed_zone_relation_refuses_the_opposite_answer() {
    let wallet = Imported::import(&dated_rows()).unwrap();
    let r = req(
        &format!("{XSD}ASK {{ <urn:a> :category ?d FILTER(?d = {ZONED}) }}"),
        1,
    );
    let mut p = evaluate(&r, &[&wallet]);
    let t = local(r.shape().unwrap());
    assert!(p.statement.answer);
    assert!(valid(&t, p.clone()));
    // Bind the public context to the proposed replacement answer too.
    p.statement = crate::statement::Statement::new(
        &r,
        &r.admit(r.verification_key).unwrap(),
        false,
        p.statement.commitment,
        p.statement.release.clone(),
    );
    assert!(!valid(&t, p));
}

#[test]
fn a_pinned_instant_does_not_pin_the_date_time_term() {
    let wallet = Imported::import(&dated_rows()).unwrap();
    for filter in [
        format!("?d = {ZONED}"),
        format!("?d IN ({LOCAL}, {ZONED})"),
        format!("?d >= {LOCAL} && ?d <= {ZONED}"),
        format!("?d = {LOCAL} || {ZONED} = ?d"),
    ] {
        let query = |condition: &str| {
            req(&format!(
            "{XSD}SELECT (IF({condition},'Y','N') AS ?k) {{ ?s :category ?d FILTER({filter}) }} ORDER BY ?k LIMIT 1"
        ), 1)
        };
        let fixed = query(&format!("?d = {LOCAL}"));
        assert_eq!(
            fixed.explain().first_failure.as_deref(),
            Some("private slice ORDER BY key variation not established"),
            "{filter}"
        );
        let r = query(&format!("sameTerm(?d, {LOCAL})"));
        let p = evaluate(&r, &[&wallet]);
        assert_eq!(
            p.statement.release.select.as_ref().unwrap().rows,
            [vec![Some(Literal::from("N").into())]],
            "{filter}"
        );
        assert!(valid(&local(r.shape().unwrap()), p), "{filter}");
    }
}

#[test]
fn tail_orders_canonical_expressions_by_the_public_keys() {
    for (keys, first) in [
        // The expression ties. In the second key a local time precedes a
        // zoned time at the same instant, even if the last key says 'a'.
        (format!("(?d = {LOCAL}) ?d ?s"), "b"),
        (format!("(?d = {LOCAL}) DESC(?d) ?s"), "a"),
        // Boolean precedes simple string in the public order.
        (format!("(IF(?s = 'b', ?d = {LOCAL}, 'x')) ?s"), "b"),
        (format!("DESC(IF(?s = 'b', ?d = {LOCAL}, 'x')) ?s"), "a"),
        // Error keys precede bound keys in ascending order.
        ("(IF(?s = 'b', ?d < 1, true)) ?s".into(), "b"),
        ("DESC(IF(?s = 'b', ?d < 1, true)) ?s".into(), "a"),
        // Two different language tags with equal text leave a tie.
        ("(IF(?s = 'b', 'x'@en, 'x'@fr)) ?s".into(), "a"),
    ] {
        let q = format!(
            "{XSD}SELECT ?s (IF(?s = 'a', {ZONED}, {LOCAL}) AS ?d)
            {{ VALUES ?s {{ 'a' 'b' }} {MASK} }} ORDER BY {keys}"
        );
        let p = with_tail(&q);
        let program = p.statement.shape.program.as_ref().unwrap();
        let release = p.statement.release;
        let mut result = release.select.unwrap();
        assert_eq!(result.rows[0][0], Some(Literal::from(first).into()), "{q}");
        assert_eq!(
            program.release(Some(result.clone())).unwrap().words,
            release.words
        );
        result.rows.reverse();
        assert!(program.release(Some(result)).is_err(), "{q}");
    }
}

#[test]
fn closed_having_extrema_and_slices_use_canonical_expressions() {
    for (query, expected) in [
        (
            format!(
                "SELECT (MIN(?x) AS ?lo) (MAX(?x) AS ?hi)
                 {{ VALUES ?x {{ 10 2 10 }} }} HAVING ({LOCAL} = {ZONED})"
            ),
            vec![2, 10],
        ),
        (
            "SELECT (MIN(?x) AS ?lo) (MAX(?x) AS ?hi)
             { VALUES (?g ?x) { ('a' 10) ('a' 2) ('b' 1) ('b' 12) } }
             GROUP BY ?g HAVING (MIN(?x) != '2' && MAX(?x) = 10)"
                .into(),
            vec![2, 10],
        ),
        (
            format!(
                "SELECT ?x {{ VALUES ?x {{ 10 2 1 }} FILTER({LOCAL} = {ZONED}) }}
                 ORDER BY DESC(?x) LIMIT 1 OFFSET 1"
            ),
            vec![2],
        ),
        (
            format!(
                "SELECT (COUNT(*) AS ?n)
                 {{ VALUES ?d {{ {LOCAL} {ZONED} }} FILTER(?d = {ZONED}) }} HAVING(COUNT(*) = 2)"
            ),
            vec![2],
        ),
    ] {
        let q = format!("{XSD}{query}");
        let row = expected
            .into_iter()
            .map(|i: i64| Some(Literal::from(i).into()))
            .collect::<Vec<_>>();
        for schema in [columns::SCHEMA, columns::WIDE_SCHEMA] {
            let mut report = ResourceReport::default();
            let program = crate::plan::Program::compile(&q, 1, 4, schema, &mut report)
                .unwrap_or_else(|e| panic!("{e:?} {:?} {q}", report.first_failure));
            let (_, release) = program.evaluate_public().unwrap();
            assert_eq!(
                release.select.unwrap().rows,
                std::slice::from_ref(&row),
                "{q}"
            );
        }
    }
}
