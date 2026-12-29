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

fn blank(name: impl Into<String>) -> Option<Term> {
    Some(BlankNode::new(name).unwrap().into())
}

fn text(value: impl Into<String>) -> Option<Term> {
    Some(Literal::new_simple_literal(value).into())
}

fn encode(
    vars: &[&str],
    rows: Vec<Vec<Option<Term>>>,
    policy: &CanonicalizationPolicy,
) -> Result<Vec<Vec<Option<String>>>, Rejected> {
    let table = QueryResult {
        vars: vars.iter().map(|v| Variable::new(*v).unwrap()).collect(),
        rows,
    };
    canonical_select(table, &GraphPattern::default(), policy).map(|result| {
        let CanonicalResult::Select { order, rows, .. } = result else {
            panic!("expected SELECT")
        };
        assert_eq!(order, RowOrder::Bag);
        rows
    })
}

// Each capacity is too small for any table that needs the RDFC-1.0 issuer.
fn tight() -> [CanonicalizationPolicy; 4] {
    [(); 4].map(|()| CanonicalizationPolicy::default()).map({
        let mut i = 0;
        move |mut policy| {
            let limit = match i {
                0 => &mut policy.max_quads,
                1 => &mut policy.max_input_bytes,
                2 => &mut policy.max_hndq_calls,
                _ => &mut policy.max_permutation_steps,
            };
            *limit = 1;
            i += 1;
            policy
        }
    })
}

#[test]
fn only_ties_that_positions_leave_open_require_rdfc_capacity() {
    let encode = |second: &str, links: &[&str], policy: &CanonicalizationPolicy| {
        // The IRI rows come last in canonical order and first in a string sort.
        let mut rows = vec![vec![blank("z"), text(second)]];
        for node in links {
            rows.push(vec![Some("<urn:i>".parse().unwrap()), blank(*node)]);
        }
        rows.push(vec![blank("a"), text("x")]);
        encode(&["x", "y"], rows, policy)
    };
    let table = |rows: &[[&str; 2]]| {
        rows.iter()
            .map(|row| row.map(|cell| Some(cell.to_owned())).to_vec())
            .collect::<Vec<_>>()
    };
    let untied = table(&[["_:b0", "\"x\""], ["_:b1", "\"y\""]]);
    let once = table(&[["_:b0", "\"x\""], ["_:b1", "\"x\""]]);
    let one_link = table(&[["_:b0", "\"x\""], ["_:b1", "\"x\""], ["<urn:i>", "_:b1"]]);
    for policy in &tight() {
        assert_eq!(encode("y", &[], policy).as_ref(), Ok(&untied));
        assert_eq!(encode("x", &[], policy).as_ref(), Ok(&once));
        // The link tells the tied nodes apart, whichever label it has.
        assert_eq!(encode("x", &["a"], policy).as_ref(), Ok(&one_link));
        assert_eq!(encode("x", &["z"], policy).as_ref(), Ok(&one_link));
        assert!(encode("x", &["a", "z"], policy).is_err(), "{policy:?}");
    }
    let issued = encode("x", &["a", "z"], &Default::default());
    assert!(issued.is_ok());
    assert_eq!(issued, encode("x", &["z", "a"], &Default::default()));
}

#[test]
fn labels_and_input_order_never_show_in_a_bag() {
    let permutations = |n: usize| {
        let mut all = vec![vec![]];
        for i in 0..n {
            all = all
                .into_iter()
                .flat_map(|p: Vec<usize>| {
                    (0..=i).map(move |at| {
                        let mut p = p.clone();
                        p.insert(at, i);
                        p
                    })
                })
                .collect();
        }
        all
    };
    // One tied group each. The first and the last two need the issuer.
    for (table, issuer) in [
        // Nodes in two columns, and rows that differ partly in repeated nodes.
        (&[[0, 1], [2, 0], [3, 4], [5, 3]][..], true),
        (&[[0, 1], [2, 0], [3, 3]], false),
        (&[[0, 1], [0, 2], [0, 3], [4, 0]], false),
        (&[[0, 1], [0, 1], [2, 3]], false),
        (&[[0, 1], [1, 0], [2, 2]], true),
        (&[[0, 1], [1, 2], [2, 0], [3, 4]], true),
    ] {
        let nodes = table.iter().flatten().max().unwrap() + 1;
        let mut expected = None;
        // A sample is enough for the largest table.
        let step = if nodes > 5 { 7 } else { 1 };
        for labels in permutations(nodes).into_iter().step_by(step) {
            for order in permutations(table.len()) {
                let rows = order.iter().map(|&i| {
                    table[i]
                        .map(|node| blank(format!("n{}", labels[node])))
                        .to_vec()
                });
                let rows = encode(&["x", "y"], rows.collect(), &Default::default()).unwrap();
                assert_eq!(expected.get_or_insert_with(|| rows.clone()), &rows);
            }
        }
        for policy in &tight() {
            let rows = table.iter().map(|row| row.map(|n| blank(format!("n{n}"))));
            let rows = rows.map(|row| row.to_vec()).collect();
            assert_eq!(encode(&["x", "y"], rows, policy).is_err(), issuer);
        }
    }
}

#[test]
fn many_unnamed_subjects_do_not_exhaust_the_issuer() {
    // Each subject has the same type and address and its own name.
    let subjects = |label: fn(usize) -> usize| {
        let mut rows = Vec::new();
        for i in 0..200 {
            let subject = || blank(format!("n{}", label(i)));
            rows.push(vec![subject(), text("type"), text("Person")]);
            rows.push(vec![subject(), text("name"), text(format!("{i:03}"))]);
            rows.push(vec![subject(), text("address"), blank("shared")]);
        }
        rows
    };
    let vars = ["s", "p", "o"];
    for policy in &tight() {
        let expected = encode(&vars, subjects(|i| i), policy).unwrap();
        assert_eq!(expected.len(), 600);
        let mut rows = subjects(|i| 199 - i);
        rows.reverse();
        assert_eq!(encode(&vars, rows, policy), Ok(expected));

        // Subjects that occur only once need no other row.
        let once = |i: usize| vec![blank(format!("n{i}"))];
        let rows = encode(&["s"], (0..500).map(once).collect(), policy).unwrap();
        assert_eq!(rows[499], [Some("_:b499".to_owned())]);
    }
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
