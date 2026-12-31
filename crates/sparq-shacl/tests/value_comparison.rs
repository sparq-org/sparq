//! How two values compare in `sh:lessThan`, `sh:lessThanOrEquals` and the value range
//! constraints, and which language tags `sh:languageIn` accepts.

use sparq_core::Graph;
use std::cmp::Ordering::{self, Equal, Greater, Less};

const PREFIXES: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> .
    @prefix ex: <http://example.org/> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";

fn conforms(data: &str, constraints: &str) -> bool {
    let load = |text: &str| Graph::load_str(&format!("{PREFIXES}{text}"), "turtle").unwrap();
    let shapes = format!("ex:S a sh:NodeShape ; sh:targetNode ex:x ; {constraints} .");
    sparq_shacl::validate(&load(data), &load(&shapes)).conforms
}

/// How `a` compares with `b`, from what the property pair constraints accept.
fn compare(a: &str, b: &str) -> Option<Ordering> {
    let accepts = |a: &str, constraint: &str, b: &str| {
        conforms(
            &format!("ex:x ex:a {a} ; ex:b {b} ."),
            &format!("sh:property [ sh:path ex:a ; sh:{constraint} ex:b ]"),
        )
    };
    let below = [accepts(a, "lessThan", b), accepts(a, "lessThanOrEquals", b)];
    let above = [accepts(b, "lessThan", a), accepts(b, "lessThanOrEquals", a)];
    match (below, above) {
        ([true, true], [false, false]) => Some(Less),
        ([false, true], [false, true]) => Some(Equal),
        ([false, false], [true, true]) => Some(Greater),
        ([false, false], [false, false]) => None,
        other => panic!("{a} and {b}: {other:?}"),
    }
}

/// The same answer from the value range constraints, with `b` as the bound.
fn compare_with_bound(a: &str, b: &str) -> Option<Ordering> {
    let accepts = |constraint: &str| {
        conforms(
            &format!("ex:x ex:a {a} ."),
            &format!("sh:property [ sh:path ex:a ; sh:{constraint} {b} ]"),
        )
    };
    let names = [
        "maxExclusive",
        "maxInclusive",
        "minInclusive",
        "minExclusive",
    ];
    match names.map(accepts) {
        [true, true, false, false] => Some(Less),
        [false, true, true, false] => Some(Equal),
        [false, false, true, true] => Some(Greater),
        [false, false, false, false] => None,
        other => panic!("{a} and {b}: {other:?}"),
    }
}

fn check(pairs: &[(&str, &str, Option<Ordering>)]) {
    for &(a, b, expected) in pairs {
        assert_eq!(compare(a, b), expected, "{a} and {b}");
        assert_eq!(compare_with_bound(a, b), expected, "{a} and the bound {b}");
    }
}

#[test]
fn numbers_compare_by_value_across_types_and_spellings() {
    check(&[
        ("1.0", "1", Some(Equal)),
        ("1.50", "1.5", Some(Equal)),
        ("1.05", "1.5", Some(Less)),
        ("+7", "007", Some(Equal)),
        ("-2.5", "-2.25", Some(Less)),
        ("1.5e0", "2.5e0", Some(Less)),
        ("2.5", "1.5e0", Some(Greater)),
        ("'1.5'^^xsd:float", "'2.5'^^xsd:float", Some(Less)),
        ("'1.5'^^xsd:float", "1.5", Some(Equal)),
        ("'2.5'^^xsd:float", "1.5e0", Some(Greater)),
        // The float nearest to 0.1 is a little more than the double nearest to 0.1.
        ("'0.1'^^xsd:float", "1e-1", Some(Greater)),
        ("'INF'^^xsd:float", "1e300", Some(Greater)),
        ("'NaN'^^xsd:double", "1", None),
    ]);
}

#[test]
fn a_sign_or_a_point_without_digits_is_no_number() {
    for bad in [
        "'-'^^xsd:decimal",
        "'+.'^^xsd:decimal",
        "'.'^^xsd:decimal",
        "'-'^^xsd:integer",
    ] {
        for good in ["-5", "0", "5", "1.5", "1e0"] {
            check(&[(bad, good, None), (good, bad, None)]);
        }
    }
}

#[test]
fn booleans_compare_only_with_booleans() {
    check(&[
        ("false", "true", Some(Less)),
        ("true", "false", Some(Greater)),
        ("true", "'1'^^xsd:boolean", Some(Equal)),
        ("false", "'0'^^xsd:boolean", Some(Equal)),
        ("true", "'true'", None),
        ("'false'", "true", None),
        ("false", "1", None),
        ("'yes'^^xsd:boolean", "true", None),
    ]);
}

#[test]
fn dates_and_times_compare_only_within_their_type() {
    check(&[
        ("'09:00:00'^^xsd:time", "'10:00:00'^^xsd:time", Some(Less)),
        (
            "'09:00:00'^^xsd:time",
            "'2020-01-01T10:00:00'^^xsd:dateTime",
            None,
        ),
        (
            "'2020-01-01'^^xsd:date",
            "'2020-01-02T00:00:00'^^xsd:dateTime",
            None,
        ),
        ("'2020-01-01'^^xsd:date", "'2020-01-02'", None),
        (
            "'2020-01-01'^^xsd:date",
            "'2020-01-02'^^xsd:date",
            Some(Less),
        ),
        ("'2020'^^xsd:gYear", "'2021'^^xsd:gYear", None),
        ("'P1D'^^xsd:duration", "'P2D'^^xsd:duration", None),
    ]);
}

#[test]
fn strings_with_a_language_compare_with_nothing() {
    check(&[
        ("'a'", "'b'", Some(Less)),
        ("'b'", "'b'", Some(Equal)),
        ("'a'@en", "'b'@en", None),
        ("'a'@en", "'b'", None),
        ("'a'", "'b'@en", None),
        ("ex:a", "ex:b", None),
    ]);
}

/// The value has to be below every other one, also when some of them have different types.
#[test]
fn a_value_is_compared_with_every_other_value() {
    let below_all = |value: &str, others: &str| {
        conforms(
            &format!("ex:x ex:a {value} ; ex:b {others} ."),
            "sh:property [ sh:path ex:a ; sh:lessThan ex:b ]",
        )
    };
    assert!(below_all("1", "3, 2, 4"));
    assert!(!below_all("2", "3, 2, 4"));
    assert!(!below_all("2", "3, 4, 1"));
    assert!(!below_all("1", "3, 'x', 4"));
    assert!(below_all("1", "3e0, 2.5, 4"));
    assert!(!below_all("3", "3e0, 2.5, 4"));
    // As floats the two larger numbers are equal, and as integers they are not.
    let float = "'16777216'^^xsd:float";
    assert!(!below_all("16777217", &format!("16777218, {float}")));
    assert!(!below_all("16777217", &format!("{float}, 16777218")));
    assert!(below_all("16777215", &format!("{float}, 16777217")));
}

#[test]
fn a_language_range_matches_whole_subtags() {
    let accepts = |value: &str, ranges: &str| {
        conforms(
            &format!("ex:x ex:a {value} ."),
            &format!("sh:property [ sh:path ex:a ; sh:languageIn ({ranges}) ]"),
        )
    };
    assert!(accepts("'x'@en", "'en'"));
    assert!(accepts("'x'@en-GB", "'en'"));
    assert!(accepts("'x'@en-GB", "'fr' 'EN'"));
    assert!(!accepts("'x'@en", "'en-GB'"));
    assert!(!accepts("'x'@fr-BE", "'en'"));
    assert!(!accepts("'x'@eng", "'en'"));
    assert!(!accepts("'x'", "'en'"));
    assert!(!accepts("ex:y", "'en'"));
    assert!(accepts("'x'@fr-BE", "'*'"));
    assert!(!accepts("'x'", "'*'"));
}
