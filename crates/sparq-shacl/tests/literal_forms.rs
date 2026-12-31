//! `sh:datatype` accepts a literal only if its lexical form is one that XSD 1.1 gives the
//! datatype. RDF literals keep the text as written, so whitespace is never trimmed.
//!
//! Every form is checked twice: as a value in the data, and through
//! [`sparq_shacl::is_well_formed_literal`].

use oxrdf::{Literal, NamedNode};
use sparq_core::Graph;

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

fn accepted(form: &str, datatype: &str) -> bool {
    let graph = |text: &str| Graph::load_str(text, "turtle").unwrap();
    let data = graph(&format!("<urn:n> <urn:p> \"{form}\"^^<{XSD}{datatype}> ."));
    let shapes = graph(&format!(
        "@prefix sh: <http://www.w3.org/ns/shacl#> .
         <urn:S> sh:targetNode <urn:n> ; sh:property [ sh:path <urn:p> ; sh:datatype <{XSD}{datatype}> ] ."
    ));
    let report = sparq_shacl::validate(&data, &shapes);
    assert_eq!(report.results.len(), usize::from(!report.conforms));
    let literal =
        Literal::new_typed_literal(form, NamedNode::new_unchecked(format!("{XSD}{datatype}")));
    assert_eq!(
        sparq_shacl::is_well_formed_literal(&literal),
        report.conforms,
        "{literal}"
    );
    report.conforms
}

#[track_caller]
fn check(datatype: &str, valid: &[&str], invalid: &[&str]) {
    for form in valid {
        assert!(accepted(form, datatype), "{form:?} is an xsd:{datatype}");
    }
    for form in invalid {
        assert!(!accepted(form, datatype), "{form:?} is no xsd:{datatype}");
    }
}

#[test]
fn integers_have_any_length() {
    let long = "9".repeat(60);
    let negative = format!("-{long}");
    check(
        "integer",
        &["0", "-0", "+7", "007", &long, &negative],
        &[
            "", "+", "-", "1.0", "1e3", " 1", "1 ", "--1", "+-1", "0x1", "1_000",
        ],
    );
    check(
        "nonNegativeInteger",
        &["0", "-0", "1", &long],
        &["-1", &negative, "", "a"],
    );
    check(
        "positiveInteger",
        &["1", "+1", &long],
        &["0", "-1", &negative, "1.0"],
    );
    check(
        "nonPositiveInteger",
        &["0", "+0", "-1", &negative],
        &["1", &long, "-1.0"],
    );
    check(
        "negativeInteger",
        &["-1", &negative],
        &["0", "-0", "1", &long, "-"],
    );
}

#[test]
fn bounded_integers_stay_in_their_range() {
    for (datatype, least, below, greatest, above) in [
        (
            "long",
            "-9223372036854775808",
            "-9223372036854775809",
            "9223372036854775807",
            "9223372036854775808",
        ),
        (
            "int",
            "-2147483648",
            "-2147483649",
            "2147483647",
            "2147483648",
        ),
        ("short", "-32768", "-32769", "32767", "32768"),
        ("byte", "-128", "-129", "127", "128"),
        (
            "unsignedLong",
            "0",
            "-1",
            "18446744073709551615",
            "18446744073709551616",
        ),
        ("unsignedInt", "0", "-1", "4294967295", "4294967296"),
        ("unsignedShort", "0", "-1", "65535", "65536"),
        ("unsignedByte", "0", "-1", "255", "256"),
    ] {
        check(
            datatype,
            &[least, greatest, "0"],
            &[below, above, "", "1.0", " 1"],
        );
    }
}

#[test]
fn decimals_and_floats() {
    let long = format!("{}.{}", "9".repeat(60), "1".repeat(60));
    check(
        "decimal",
        &["1", "-1.5", "+.5", "5.", &long],
        &["", ".", "+", "-.", "1.2.3", "1e3", "INF", " 1.5"],
    );
    for datatype in ["float", "double"] {
        check(
            datatype,
            &[
                "1", "-1.5", ".5e3", "5.E-3", "1e+3", "1e999", "INF", "+INF", "-INF", "NaN",
            ],
            &[
                "", "e3", "1e", "1e1.5", ".", ".e3", "inf", "nan", "Infinity", "-NaN", "1 ",
            ],
        );
    }
}

#[test]
fn booleans() {
    check(
        "boolean",
        &["true", "false", "1", "0"],
        &["", "True", "FALSE", "yes", "2", "01", " true"],
    );
}

#[test]
fn dates_exist_in_the_calendar() {
    check(
        "date",
        &[
            "2024-02-29",
            "2000-02-29",
            "2023-02-28",
            "2024-04-30",
            "2024-12-31",
            "2024-01-01Z",
            "2024-01-01+14:00",
            "2024-01-01-13:59",
            "-0044-03-15",
            "0000-01-01",
            "12024-01-01",
            "-0044-03-15-05:00",
        ],
        &[
            "",
            "2023-02-29",
            "1900-02-29",
            "2024-04-31",
            "2024-13-01",
            "2024-00-10",
            "2024-01-00",
            "2024-01-32",
            "024-01-01",
            "02024-01-01",
            "2024-1-01",
            "2024-01-1",
            "2024-01-011",
            "2024-01",
            "2024-01-01-01",
            "2024/01/01",
            "+2024-01-01",
            "20x4-01-01",
            "2024-0a-01",
            "2024-01-0a",
            "2024-01-01+14:01",
            "2024-01-01+15:00",
            "2024-01-01+05:60",
            "2024-01-01+5:00",
            "2024-01-01z",
            "2024-01-01T00:00:00",
            " 2024-01-01",
            "2024-01-01 ",
            "2024-01-01 Z",
        ],
    );
}

#[test]
fn the_calendar_repeats_for_years_of_any_length() {
    let year = |tail: &str| format!("9{}{tail}", "7".repeat(40));
    let (leap, common) = (year("2024"), year("1900"));
    check(
        "date",
        &[
            &format!("{leap}-02-29"),
            &format!("-{leap}-02-29Z"),
            &format!("{common}-02-28"),
        ],
        &[
            &format!("{common}-02-29"),
            &format!("0{leap}-02-29"),
            &format!("{leap}-02-30"),
            &format!("x{leap}-02-29"),
        ],
    );
    check(
        "dateTime",
        &[&format!("{leap}-02-29T23:59:59.9-14:00")],
        &[
            &format!("{common}-02-29T00:00:00"),
            &format!("{leap}-02-29T24:00:01"),
        ],
    );
    check(
        "dateTimeStamp",
        &[&format!("{leap}-02-29T00:00:00Z")],
        &[&format!("{leap}-02-29T00:00:00")],
    );
}

/// The forms of a time, valid and invalid. `xsd:dateTime` puts a date before them.
const TIMES: [&str; 10] = [
    "00:00:00",
    "23:59:59",
    "12:30:45.5",
    "12:30:45.000",
    "24:00:00",
    "24:00:00.00",
    "12:30:45Z",
    "12:30:45+14:00",
    "12:30:45.25-00:30",
    "24:00:00Z",
];
const NO_TIMES: [&str; 26] = [
    "",
    "Z",
    "12",
    "12:30",
    "12:30Z",
    "12:30:",
    "25:00:00",
    "24:00:01",
    "24:01:00",
    "24:00:00.1",
    "12:60:00",
    "12:30:60",
    "1:30:45",
    "12:3:45",
    "12:30:5",
    "12:30:45.",
    "12:30:45.5x",
    "12:30:45:10",
    "-12:30:45",
    "12:30:45+14:01",
    "12:30:45+15:00",
    "12:30:45+05:60",
    "12:30:45+5:00",
    "12:30:45 Z",
    "12:30:45 ",
    "12:30:45z",
];

#[test]
fn times_have_seconds() {
    check("time", &TIMES, &NO_TIMES);
    check(
        "time",
        &[],
        &[" 12:30:45", "2024-01-01T12:30:45", "T12:30:45"],
    );
}

#[test]
fn a_date_time_is_a_date_and_a_time() {
    let on = |time: &&str| format!("2024-02-29T{time}");
    let (times, no_times): (Vec<_>, Vec<_>) = (
        TIMES.iter().map(on).collect(),
        NO_TIMES.iter().map(on).collect(),
    );
    let refs = |v: &'static [&str]| v.to_vec();
    let (valid, invalid): (Vec<_>, Vec<_>) = (
        times.iter().map(String::as_str).collect(),
        no_times.iter().map(String::as_str).collect(),
    );
    check("dateTime", &valid, &invalid);
    check(
        "dateTime",
        &refs(&["-0044-03-15T12:00:00", "12024-01-01T00:00:00Z"]),
        &refs(&[
            "2024-02-29",
            "2023-02-29T12:00:00",
            "2024-02-29 12:00:00",
            "2024-02-29t12:00:00",
            "02024-02-29T12:00:00",
            " 2024-02-29T12:00:00",
            "2024-02-29ZT12:00:00",
        ]),
    );
}

#[test]
fn a_date_time_stamp_names_its_timezone() {
    check(
        "dateTimeStamp",
        &["2024-02-29T12:00:00Z", "2024-02-29T24:00:00-05:00"],
        &[
            "2024-02-29T12:00:00",
            "2024-02-29T12:00Z",
            "2024-02-30T12:00:00Z",
            "12:00:00Z",
        ],
    );
}

#[test]
fn datatypes_without_a_known_form_accept_everything() {
    check("string", &["", " a "], &[]);
    check("gYear", &["2024", "any text"], &[]);
}
