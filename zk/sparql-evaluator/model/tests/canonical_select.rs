//! SELECT encoding and result-form checks with no wallet, evaluator run or prover.
#![cfg(feature = "authenticated-rdf")]

use oxrdf::{BlankNode, Literal, Term, Variable};
use spargebra::{Query, SparqlParser, algebra::GraphPattern};
use sparq_engine::QueryResult;
use sparq_proved_evaluator_model::{
    Rejected, RowOrder,
    authenticated_rdf::{canonical_select, check_select, check_select_with_method_order},
    v3::{CanonicalResult, CanonicalizationPolicy},
};

type Check = fn(&Query, &[String], &[Vec<Option<String>>]) -> Result<(), Rejected>;

fn check(query: &str, vars: &[&str], rows: &[&[&str]]) -> Result<(), Rejected> {
    check_with(check_select, query, vars, rows)
}

fn check_with(check: Check, query: &str, vars: &[&str], rows: &[&[&str]]) -> Result<(), Rejected> {
    let query = SparqlParser::new().parse_query(query).unwrap();
    let variables: Vec<_> = vars.iter().map(|v| (*v).to_owned()).collect();
    let rows: Vec<_> = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|v| (*v != "UNDEF").then(|| (*v).to_owned()))
                .collect()
        })
        .collect();
    check(&query, &variables, &rows)
}

#[test]
fn a_method_can_declare_only_its_order_by_sequence() {
    let check = |query: &str, rows: &[&[&str]]| {
        check_with(check_select_with_method_order, query, &["x"], rows)
    };
    let ordered = "SELECT ?x { ?s <urn:p> ?x } ORDER BY ?x";
    let rows: &[&[&str]] = &[&["\"a\""], &["<urn:a>"]];
    assert!(check_with(check_select, ordered, &["x"], rows).is_err());
    check(ordered, rows).unwrap();
    // A subquery's order does not order the table.
    let nested = "SELECT ?x { SELECT ?x { ?s <urn:p> ?x } ORDER BY ?x }";
    for bag in [BAG, nested] {
        assert!(check(bag, rows).is_err(), "{bag}");
        check(bag, &[&["<urn:a>"], &["\"a\""]]).unwrap();
    }
    // The other rules still apply.
    for bad in [&["_:b1"][..], &["\"a\"@EN"], &["<urn:a>", "<urn:a>"]] {
        assert!(check(ordered, &[bad]).is_err(), "{bad:?}");
    }
}

const BAG: &str = "SELECT ?x { ?s <urn:p> ?x }";
const TWO: &str = "SELECT ?x ?y { ?x <urn:p> ?y }";

#[test]
fn projection_is_exact_even_without_solutions() {
    let alias = "SELECT DISTINCT ?z (?v AS ?a) { ?z <urn:p> ?v } LIMIT 1 OFFSET 2";
    check(alias, &["z", "a"], &[]).unwrap();
    for vars in [
        &["a", "z"][..],
        &["z", "v"],
        &["z", "z"],
        &["z"],
        &["z", "a", "v"],
    ] {
        assert!(check(alias, vars, &[]).is_err(), "{vars:?}");
    }
    let star = "SELECT REDUCED * { ?é ?z ?A }";
    check(star, &["A", "z", "é"], &[]).unwrap();
    assert!(check(star, &["é", "z", "A"], &[]).is_err());
    check("SELECT * {}", &[], &[&[]]).unwrap();
    assert!(check("ASK {}", &[], &[]).is_err());

    // Even an algebra supplied directly by a caller cannot authorize duplicates.
    let mut query = SparqlParser::new().parse_query(TWO).unwrap();
    let Query::Select {
        pattern: GraphPattern::Project { variables, .. },
        ..
    } = &mut query
    else {
        panic!("expected SELECT projection")
    };
    variables[1] = variables[0].clone();
    assert!(check_select(&query, &["x".into(), "x".into()], &[]).is_err());
    let Query::Select { pattern, .. } = &mut query else {
        unreachable!()
    };
    *pattern = GraphPattern::default();
    assert!(check_select(&query, &[], &[]).is_err());
}

#[test]
fn every_row_has_a_cell_for_each_variable() {
    let valid: &[&str] = &["UNDEF", "\"\""];
    check(TWO, &["x", "y"], &[valid, valid]).unwrap();
    for invalid in [&["UNDEF"][..], &["UNDEF", "\"\"", "UNDEF"]] {
        assert!(check(TWO, &["x", "y"], &[valid, invalid]).is_err());
    }
    let table = QueryResult {
        vars: vec![Variable::new("x").unwrap()],
        rows: vec![vec![None], vec![]],
    };
    assert_eq!(
        canonical_select(table, &GraphPattern::default(), &Default::default()),
        Err(Rejected("V3 result row width"))
    );
}

#[test]
fn only_ties_with_a_repeated_blank_node_require_rdfc_capacity() {
    let encode = |second: &str, last: Option<&str>, policy: CanonicalizationPolicy| {
        let row = |node: &str, text: &str| {
            vec![
                Some(Term::BlankNode(BlankNode::new(node).unwrap())),
                Some(Term::Literal(Literal::new_simple_literal(text))),
            ]
        };
        let table = QueryResult {
            vars: ["x", "y"].map(|v| Variable::new(v).unwrap()).into(),
            // A string sort of the intermediate RDFC table puts the IRI first.
            rows: vec![
                row("z", second),
                vec![
                    Some("<urn:i>".parse().unwrap()),
                    last.map(|node| Term::BlankNode(BlankNode::new(node).unwrap())),
                ],
                row("a", "x"),
            ],
        };
        canonical_select(table, &GraphPattern::default(), &policy)
    };
    let expected = |second: &str| CanonicalResult::Select {
        variables: vec!["x".into(), "y".into()],
        order: RowOrder::Bag,
        rows: vec![
            vec![Some("_:b0".into()), Some("\"x\"".into())],
            vec![Some("_:b1".into()), Some(format!("\"{second}\""))],
            vec![Some("<urn:i>".into()), None],
        ],
    };
    // The two tied nodes differ: one occurs again in the last row. Renaming
    // the nodes does not change the table.
    let repeated = encode("x", Some("a"), Default::default()).unwrap();
    assert_eq!(
        encode("x", Some("z"), Default::default()),
        Ok(repeated.clone())
    );
    assert_ne!(repeated, expected("x"));
    for policy in [
        CanonicalizationPolicy {
            max_quads: 1,
            ..Default::default()
        },
        CanonicalizationPolicy {
            max_input_bytes: 1,
            ..Default::default()
        },
        CanonicalizationPolicy {
            max_hndq_calls: 1,
            ..Default::default()
        },
        CanonicalizationPolicy {
            max_permutation_steps: 1,
            ..Default::default()
        },
    ] {
        // Neither different rows nor ties between nodes that occur only once
        // require the issuer.
        assert_eq!(encode("y", None, policy.clone()), Ok(expected("y")));
        assert_eq!(encode("x", None, policy.clone()), Ok(expected("x")));
        assert!(
            encode("x", Some("a"), policy.clone()).is_err(),
            "{policy:?}"
        );
    }
}

#[test]
fn many_unnamed_subjects_do_not_exhaust_the_issuer() {
    let rows = |names: &mut dyn Iterator<Item = usize>| QueryResult {
        vars: [Variable::new("x").unwrap()].into(),
        rows: names
            .map(|i| {
                vec![Some(Term::BlankNode(
                    BlankNode::new(format!("n{i}")).unwrap(),
                ))]
            })
            .collect(),
    };
    let encode =
        |table| canonical_select(table, &GraphPattern::default(), &Default::default()).unwrap();
    let CanonicalResult::Select { rows: cells, .. } = encode(rows(&mut (0..500))) else {
        panic!("expected SELECT")
    };
    assert_eq!(cells.len(), 500);
    assert_eq!(cells[499], [Some("_:b499".into())]);
    assert_eq!(
        encode(rows(&mut (0..500))),
        encode(rows(&mut (0..500).rev()))
    );
}

#[test]
fn cells_are_single_canonical_terms_with_lowercase_tags() {
    let cell = |s: &str| check(BAG, &["x"], &[&[s]]);
    for text in [
        "<urn:é>",
        "\"a\"@en-gb",
        "\"<<\"",
        "\"\\n\"",
        "\"abc\"^^<urn:custom>",
        "\"01\"^^<http://www.w3.org/2001/XMLSchema#integer>",
    ] {
        cell(text).unwrap();
    }
    for text in [
        "",
        "a",
        "1",
        "<urn:a> <urn:b>",
        "<urn:a> ",
        " <urn:a>",
        "<relative>",
        "<urn:\\u0061>",
        "\"\\u0061\"",
        "\"a\"@EN-gb",
        "\"a\"@en-GB",
        "\"a\"^^<http://www.w3.org/2001/XMLSchema#string>",
    ] {
        assert!(cell(text).is_err(), "{text:?}");
    }
    // Both valid and malformed triple syntax must stop before recursive parsing.
    for text in [
        "<<( <urn:s> <urn:p> <urn:o> )>>",
        "<<",
        "   <<(",
        &"<<(".repeat(10_000),
    ] {
        assert_eq!(cell(text), Err(Rejected("triple term in SELECT result")));
    }
}

#[test]
fn first_occurrence_runs_across_columns_rows_and_double_digit_labels() {
    let check_two = |rows: &[&[&str]]| check(TWO, &["x", "y"], rows);
    // Both the decreasing label order and a different equality pattern are fine.
    check_two(&[&["_:b0", "_:b1"], &["_:b1", "_:b0"], &["_:b0", "_:b0"]]).unwrap();
    for bad in [
        "_:x",
        "_:b1",
        "_:b00",
        "_:b",
        "_:b18446744073709551616",
        "_:c14n0",
    ] {
        assert!(check_two(&[&[bad, "_:b0"]]).is_err(), "{bad}");
    }
    assert!(check_two(&[&["_:b0", "_:b2"]]).is_err());
    assert!(check_two(&[&["_:b0", "_:b0"], &["_:b2", "_:b1"]]).is_err());
    let rows = (0..=11)
        .map(|i| vec![Some(format!("_:b{i}"))])
        .collect::<Vec<_>>();
    let query = SparqlParser::new().parse_query(BAG).unwrap();
    check_select(&query, &["x".into()], &rows).unwrap();
}

#[test]
fn bag_order_uses_term_kind_then_spelling_and_ignores_subquery_order() {
    let values = ["UNDEF", "_:b0", "<urn:a>", "<urn:z>", "\"10\"", "\"2\""];
    let mut rows = values.map(|v| [v]);
    let subquery = "SELECT ?x { { SELECT ?x { ?s <urn:p> ?x } ORDER BY DESC(?x) } }";
    for q in [BAG, subquery] {
        let valid = |rows: &[[&str; 1]; 6]| check(q, &["x"], &rows.each_ref().map(|r| &r[..]));
        valid(&rows).unwrap();
        for i in 1..rows.len() {
            rows.swap(i - 1, i);
            assert!(valid(&rows).is_err(), "{q}, {i}");
            rows.swap(i - 1, i);
        }
    }
    // Different blank nodes do not excuse an inversion in another column.
    assert!(check(TWO, &["x", "y"], &[&["_:b0", "\"z\""], &["_:b1", "\"a\""]]).is_err());
}

#[test]
fn projected_keys_use_value_order_direction_and_ascending_term_ties() {
    let q = "SELECT DISTINCT ?x ?y { ?x <urn:p> ?y } ORDER BY DESC(?y) ASC(?x) LIMIT 9";
    let ten = "\"10\"^^<http://www.w3.org/2001/XMLSchema#integer>";
    let two = "\"2\"^^<http://www.w3.org/2001/XMLSchema#integer>";
    let also_two = "\"02\"^^<http://www.w3.org/2001/XMLSchema#integer>";
    let mut rows: [&[&str]; 5] = [
        &["<urn:z>", ten],
        &["<urn:a>", also_two],
        &["<urn:a>", two],
        &["<urn:b>", two],
        &["<urn:a>", "UNDEF"],
    ];
    check(q, &["x", "y"], &rows).unwrap();
    for i in 1..rows.len() {
        rows.swap(i - 1, i);
        assert!(check(q, &["x", "y"], &rows).is_err(), "key or tie {i}");
        rows.swap(i - 1, i);
    }
    // The instants tie under the implicit UTC zone. Only the second key
    // places "z" before "a", against both projection and spelling order.
    let q = "SELECT ?x ?y { ?x <urn:p> ?y } ORDER BY ?y DESC(?x)";
    let local = "\"2025-01-01T00:00:00\"^^<http://www.w3.org/2001/XMLSchema#dateTime>";
    let offset = "\"2024-12-31T19:00:00-05:00\"^^<http://www.w3.org/2001/XMLSchema#dateTime>";
    let first: &[&str] = &["\"z\"", local];
    let last: &[&str] = &["\"a\"", offset];
    check(q, &["x", "y"], &[first, last]).unwrap();
    assert!(check(q, &["x", "y"], &[last, first]).is_err());
    let q = "SELECT ?x ?y { ?x <urn:p> ?y } ORDER BY ?x";
    check(
        q,
        &["x", "y"],
        &[&["_:b0", "_:b1"], &["_:b1", "_:b0"], &["_:b0", "_:b1"]],
    )
    .unwrap();
    assert!(check(q, &["x", "y"], &[&["_:b0", "\"b\""], &["_:b1", "\"a\""]]).is_err());
}

#[test]
fn a_hidden_or_expression_key_skips_only_order() {
    for q in [
        "SELECT ?x { ?s <urn:p> ?x } ORDER BY ?s",
        "SELECT ?x { ?s <urn:p> ?x } ORDER BY ?x DESC(STR(?x))",
    ] {
        check(q, &["x"], &[&["\"z\""], &["\"a\""]]).unwrap();
        assert!(check(q, &["s"], &[]).is_err());
        assert!(check(q, &["x"], &[&[]]).is_err());
        for bad in ["_:b1", "\"a\"@EN", "<urn:a> <urn:b>"] {
            assert!(check(q, &["x"], &[&[bad]]).is_err());
        }
    }
}
