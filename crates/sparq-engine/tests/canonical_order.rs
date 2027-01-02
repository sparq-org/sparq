#![cfg(feature = "canonical-answers")]

use oxrdf::vocab::{rdf, xsd};
use oxrdf::{BaseDirection, BlankNode, Literal, NamedNode, NamedNodeRef, Term, Triple};
use sparq_engine::canonical::{row_order, term_order, value_order};
use std::cmp::Ordering::{self, Equal, Greater, Less};

fn iri(s: &str) -> Term {
    NamedNode::new(s).unwrap().into()
}

fn blank(label: &str) -> Term {
    BlankNode::new(label).unwrap().into()
}

fn typed(s: &str, datatype: NamedNodeRef<'_>) -> Term {
    Literal::new_typed_literal(s, datatype).into()
}

fn lang(s: &str, tag: &str) -> Term {
    Literal::new_language_tagged_literal(s, tag).unwrap().into()
}

fn triple(label: &str, object: Term) -> Term {
    Triple::new(
        BlankNode::new(label).unwrap(),
        NamedNode::new("urn:p").unwrap(),
        object,
    )
    .into()
}

fn by_value(a: &Term, b: &Term) -> Ordering {
    value_order(Some(a), Some(b))
}

// The outer list is strictly increasing. Each inner list is one value class.
fn classes() -> Vec<Vec<Term>> {
    let wide = "9".repeat(320);
    vec![
        vec![blank("z"), blank("a")],
        vec![iri("urn:a")],
        vec![iri("urn:a!")],
        vec![typed("-INF", xsd::FLOAT)],
        vec![typed(&format!("-{wide}"), xsd::INTEGER)],
        vec![typed("-128", xsd::BYTE)],
        vec![
            typed("-0", xsd::FLOAT),
            typed("+0.0", xsd::DECIMAL),
            typed("0", xsd::INT),
        ],
        vec![typed(&format!(".{}1", "0".repeat(330)), xsd::DECIMAL)],
        vec![typed("0.1", xsd::DECIMAL)],
        vec![typed("0.1", xsd::DOUBLE)],
        vec![typed("0.1", xsd::FLOAT)],
        vec![
            typed("+01", xsd::INTEGER),
            typed("1.", xsd::DECIMAL),
            typed("1", xsd::DOUBLE),
        ],
        vec![typed("9007199254740992", xsd::DOUBLE)],
        vec![typed("9007199254740993", xsd::INTEGER)],
        vec![typed(&wide, xsd::INTEGER)],
        vec![typed("INF", xsd::DOUBLE)],
        vec![typed("\t", xsd::STRING)],
        vec![typed("!", xsd::STRING)],
        vec![typed("false", xsd::BOOLEAN), typed("0", xsd::BOOLEAN)],
        vec![typed("true", xsd::BOOLEAN), typed("1", xsd::BOOLEAN)],
        vec![typed("2020-01-01T01:00:00+02:00", xsd::DATE_TIME)],
        vec![
            typed("2019-12-31T24:00:00", xsd::DATE_TIME),
            typed("2020-01-01T00:00:00Z", xsd::DATE_TIME),
        ],
        vec![
            typed("2020-01-01T00:00:00.00000001", xsd::DATE_TIME),
            typed("2020-01-01T01:00:00.000000010+01:00", xsd::DATE_TIME),
        ],
        vec![typed("2020-01-01T00:00:00.00000002Z", xsd::DATE_TIME)],
        vec![typed("1980-01-01+02:00", xsd::DATE)],
        vec![
            typed("1980-01-01", xsd::DATE),
            typed("1980-01-01Z", xsd::DATE),
        ],
        vec![lang("a", "EN")],
        vec![lang("a", "fr")],
        vec![lang("b", "de")],
        vec![typed("001", xsd::BOOLEAN)],
        vec![typed("128", xsd::BYTE)],
        vec![typed("1999-01-01T00:00:00Z", xsd::DATE_TIME_STAMP)],
        vec![typed("2001-02-29", xsd::DATE)],
        vec![typed("NaN", xsd::DOUBLE)],
        vec![typed("NaN", xsd::FLOAT)],
        vec![
            Literal::new_directional_language_tagged_literal("a", "en", BaseDirection::Ltr)
                .unwrap()
                .into(),
        ],
        vec![typed("b", NamedNodeRef::new("urn:dt").unwrap())],
        vec![typed("no-tag", rdf::LANG_STRING)],
        vec![triple("a", blank("z")), triple("z", blank("a"))],
        vec![triple("b", typed("02", xsd::INTEGER))],
        vec![triple("a", typed("2", xsd::INTEGER))],
        vec![triple("a", typed("10", xsd::INTEGER))],
        vec![triple("z", triple("a", typed("02", xsd::INTEGER)))],
        vec![triple("a", triple("a", typed("2", xsd::INTEGER)))],
    ]
}

#[test]
fn literal_validity_exact_values_and_recursive_triples() {
    let groups = classes();
    for (i, group) in groups.iter().enumerate() {
        for t in group {
            assert_eq!(value_order(None, Some(t)), Less);
            assert_eq!(value_order(Some(t), None), Greater);
            for (j, other) in groups.iter().enumerate() {
                for u in other {
                    assert_eq!(by_value(t, u), i.cmp(&j), "{t} and {u}");
                }
            }
        }
    }
}

#[test]
fn canonical_spelling_and_label_ties() {
    // The closing '>' and the N-Triples escape for a tab are significant.
    assert_eq!(term_order(&iri("urn:a"), &iri("urn:a!")), Greater);
    assert_eq!(
        term_order(&typed("\t", xsd::STRING), &typed("!", xsd::STRING)),
        Greater
    );
    assert_eq!(
        term_order(&typed("10", xsd::INTEGER), &typed("2", xsd::INTEGER)),
        Less
    );
    assert_eq!(term_order(&lang("x", "en"), &lang("x", "FR")), Less);
    let x = triple("a", triple("z", blank("a")));
    let y = triple("b", triple("a", blank("a")));
    let z = triple("b", triple("a", blank("b")));
    assert_eq!(term_order(&x, &y), Equal);
    assert_eq!(term_order(&y, &z), Equal);
    let a = vec![Some(x), Some(iri("urn:z"))];
    let b = vec![Some(y), Some(iri("urn:a"))];
    let c = vec![Some(z), Some(iri("urn:a"))];
    assert_eq!(row_order(&a, &b, None), Greater);
    assert_eq!(row_order(&b, &c, Some(&[(0, true)])), Less);
    assert_eq!(row_order(&a[..1], &b[..1], Some(&[(0, true)])), Less);
    assert_eq!(row_order(&[None], &b[..1], None), Less);
    assert_eq!(row_order(&[None], &b[..1], Some(&[(0, true)])), Greater);
    assert_eq!(row_order(&a, &b, Some(&[(0, false), (1, true)])), Less);
    assert_eq!(row_order(&a, &b, Some(&[(5, true)])), Greater);
}

fn order_laws<T: std::fmt::Debug>(items: &[T], cmp: impl Fn(&T, &T) -> Ordering) {
    let matrix: Vec<Vec<_>> = items
        .iter()
        .map(|a| items.iter().map(|b| cmp(a, b)).collect())
        .collect();
    for (i, a) in items.iter().enumerate() {
        assert_eq!(matrix[i][i], Equal, "{a:?}");
        for (j, b) in items.iter().enumerate() {
            assert_eq!(matrix[i][j], matrix[j][i].reverse(), "{a:?} {b:?}");
            if matrix[i][j] != Greater {
                for (k, c) in items.iter().enumerate() {
                    if matrix[j][k] != Greater {
                        assert_ne!(matrix[i][k], Greater, "{a:?} {b:?} {c:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn term_value_and_row_orders_are_total_antisymmetric_and_transitive() {
    let terms: Vec<_> = classes().into_iter().flatten().collect();
    order_laws(&terms, term_order);
    let mut values: Vec<_> = terms.into_iter().map(Some).collect();
    values.push(None);
    order_laws(&values, |a, b| value_order(a.as_ref(), b.as_ref()));
    let mut rows: Vec<_> = values
        .iter()
        .zip(values.iter().rev())
        .map(|(a, b)| vec![a.clone(), b.clone()])
        .collect();
    rows.extend([vec![], vec![None], vec![None, None]]);
    order_laws(&rows, |a, b| row_order(a, b, None));
    order_laws(&rows, |a, b| {
        row_order(a, b, Some(&[(1, true), (0, false)]))
    });
}

#[test]
fn calendar_validity_and_timezones_across_wide_year_boundaries() {
    for digits in [4, 9, 10, 11, 30, 100] {
        let year = format!("1{}", "0".repeat(digits));
        let prior = "9".repeat(digits);
        let before = typed(&format!("-{year}-12-31T23:00:00"), xsd::DATE_TIME);
        let after = typed(&format!("-{prior}-01-01T01:00:00+02:00"), xsd::DATE_TIME);
        assert_eq!(by_value(&before, &after), Equal, "{before} {after}");
        let next_negative = format!("-1{}1", "0".repeat(digits - 1));
        for (prev, current) in [(prior, year.clone()), (next_negative, format!("-{year}"))] {
            let before = typed(&format!("{prev}-12-31T23:00:00"), xsd::DATE_TIME);
            let after = typed(&format!("{current}-01-01T01:00:00+02:00"), xsd::DATE_TIME);
            let later = typed(&format!("{current}-01-01T00:00:00Z"), xsd::DATE_TIME);
            assert_eq!(by_value(&before, &after), Equal, "{before} {after}");
            assert_eq!(by_value(&after, &later), Less);
            let leap = typed(&format!("{current}-02-29"), xsd::DATE);
            let invalid = typed(&format!("{current}-02-30"), xsd::DATE);
            assert_eq!(by_value(&leap, &lang("a", "en")), Less);
            assert_eq!(by_value(&invalid, &lang("a", "en")), Greater);
        }
        let malformed = typed(&format!("0{year}-02-29"), xsd::DATE);
        assert_eq!(by_value(&malformed, &lang("a", "en")), Greater);
    }
}

#[test]
fn years_of_any_length_are_in_the_order_of_time() {
    let years = [
        "-200000000000",
        "-120000000000",
        "-110000000000",
        "-20000000000",
        "-12000000000",
        "-11999999999",
        "-1000000000",
        "-999999999",
        "-0001",
        "0000",
        "0001",
        "999999999",
        "1000000000",
        "1000001970",
        "11999999999",
        "12000000000",
        "20000000000",
        "110000000000",
        "120000000000",
        "200000000000",
    ];
    for (i, a) in years.iter().enumerate() {
        for (j, b) in years.iter().enumerate() {
            for datatype in [xsd::DATE, xsd::DATE_TIME] {
                let time = if datatype == xsd::DATE {
                    ""
                } else {
                    "T00:00:00Z"
                };
                let of = |year: &str| typed(&format!("{year}-01-01{time}"), datatype);
                assert_eq!(by_value(&of(a), &of(b)), i.cmp(&j), "{a} {b}");
            }
        }
    }
}
