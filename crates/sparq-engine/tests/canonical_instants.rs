#![cfg(feature = "canonical-answers")]
//! Canonical answers order dates and times by their instant, also in years with any number of
//! digits, where the calendar works on the last nine only.

use oxrdf::vocab::xsd;
use oxrdf::{Literal, NamedNodeRef, Term};
use sparq_engine::canonical::value_order;
use std::cmp::Ordering;

fn typed(lexical: &str, datatype: NamedNodeRef<'_>) -> Term {
    Literal::new_typed_literal(lexical, datatype).into()
}

/// Each line is later than the lines above it. The members of a line are the same instant.
const TIMES: [&[&str]; 21] = [
    &["-200000000000000000000-06-01T00:00:00Z"],
    &["-100000000000000000001-06-01T00:00:00Z"],
    &["-100000000000000000000-06-01T00:00:00Z"],
    &["-20000000000-06-01T00:00:00Z"],
    &["-10000000001-01-01T00:00:00Z"],
    &["-10000000001-12-31T23:00:00Z", "-10000000000-01-01T01:00:00+02:00"],
    &["-9999999999-06-01T00:00:00Z"],
    &["-1000000000-06-01T00:00:00Z"],
    &["-1000000000-12-31T23:59:59Z", "-999999999-01-01T01:59:59+02:00"],
    &["-999999999-01-01T00:00:00Z", "-1000000000-12-31T24:00:00Z"],
    &["-0001-06-01T00:00:00Z"],
    &["1970-01-01T00:00:00Z"],
    &["1970-01-01T00:00:00.0000001Z", "1970-01-01T02:00:00.00000010+02:00"],
    &["1970-01-01T00:00:00.00000011Z"],
    &["999999999-12-31T23:59:59Z"],
    &["1000000000-01-01T00:00:00Z", "999999999-12-31T24:00:00Z", "1000000000-01-01T14:00:00+14:00"],
    &["1000001969-12-31T23:59:59.9Z"],
    &["1000001970-01-01T00:00:00Z"],
    &["9999999999-12-31T23:59:59Z", "10000000000-01-01T00:59:59+01:00"],
    &["10000000000-01-01T00:00:00Z"],
    &["100000000000000000000-01-01T00:00:00Z", "99999999999999999999-12-31T23:00:00-01:00"],
];

#[test]
fn the_instants_of_all_years_are_ordered() {
    for (i, earlier) in TIMES.iter().enumerate() {
        for (j, later) in TIMES.iter().enumerate() {
            for (a, b) in earlier.iter().flat_map(|a| later.iter().map(move |b| (a, b))) {
                let (x, y) = (typed(a, xsd::DATE_TIME), typed(b, xsd::DATE_TIME));
                assert_eq!(value_order(Some(&x), Some(&y)), i.cmp(&j), "{a} {b}");
            }
        }
    }
}

#[test]
fn a_year_that_is_no_number_is_no_date() {
    // An ill-typed literal comes after every date and after every text with a language tag.
    let text = Term::from(Literal::new_language_tagged_literal("a", "en").unwrap());
    for (date, valid) in [
        ("1234567890-06-01", true),
        ("-1234567890-06-01", true),
        ("123456789-06-01", true),
        ("012345678-06-01", false),
        ("0123456789-06-01", false),
        ("12345678901-06-01", true),
        ("01234567890-06-01", false),
        ("-01234567890-06-01", false),
        ("1a234567890-06-01", false),
        ("+1234567890-06-01", false),
    ] {
        let order = value_order(Some(&typed(date, xsd::DATE)), Some(&text));
        assert_eq!(order, if valid { Ordering::Less } else { Ordering::Greater }, "{date}");
    }
}
