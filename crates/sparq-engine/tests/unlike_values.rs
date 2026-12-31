//! What the comparison operators say about values of different kinds, of datatypes that the
//! engine doesn't know, and about ill-formed literals.
//!
//! `=` is false only if the two values are known to differ. `<` orders values of one kind.
//! Everything else is an error, so a filter keeps neither the comparison nor its negation.

use sparq_core::Graph;
use sparq_engine::{QueryBudget, query_with_budget};

/// Each line: two values, then for `a = b`, `a < b` and `a > b` the letter `t` or `f`, or `-` for
/// an error, first with the usual answers, then with the canonical ones.
const CASES: &[(&str, &str, &str, &str)] = &[
    // Language tags match in any case. The base direction is a part of the value.
    ("'a'@en", "'a'@EN", "tff", "t--"),
    ("'a'@en", "'b'@en", "ftf", "f--"),
    ("'a'@en", "'a'@de", "f--", "f--"),
    ("'a'@en--ltr", "'a'@EN--ltr", "tff", "t--"),
    ("'a'@en--ltr", "'b'@EN--ltr", "ftf", "---"),
    ("'a'@en", "'a'@en--ltr", "f--", "---"),
    ("'a'@en--ltr", "'a'@en--rtl", "f--", "---"),
    ("'a'@en--ltr", "'b'@en--rtl", "f--", "---"),
    ("'a'@en", "'a'", "f--", "f--"),
    ("'a'@en", "1", "f--", "f--"),
    ("'a'@en", "'a'^^:type", "f--", "---"),
    ("'a'@en", "'x'^^xsd:integer", "f--", "---"),
    ("'a'@en", "'2000-13-01'^^xsd:date", "---", "---"),
    // Datatypes that the engine doesn't know.
    ("'a'^^:type", "'a'^^:type", "t--", "t--"),
    ("'a'^^:type", "'b'^^:type", "---", "---"),
    ("'a'^^:type", "'a'^^:other", "---", "---"),
    ("'a'^^:type", "'a'", "---", "---"),
    ("'a'^^:type", "1", "---", "---"),
    ("'a'^^:type", "true", "---", "---"),
    // XSD datatypes without an operator of their own.
    ("'a'^^xsd:anyURI", "'a'^^xsd:anyURI", "tff", "t--"),
    ("'a'^^xsd:anyURI", "'b'^^xsd:anyURI", "ftf", "---"),
    ("'a'^^xsd:anyURI", "'a'^^xsd:token", "---", "---"),
    ("'a'^^xsd:anyURI", "'b'^^xsd:token", "---", "---"),
    ("'a'^^xsd:anyURI", "'a'", "---", "---"),
    // Binary values by their bytes.
    ("'0a'^^xsd:hexBinary", "'0A'^^xsd:hexBinary", "tff", "---"),
    ("'0a'^^xsd:hexBinary", "'0B'^^xsd:hexBinary", "ftf", "---"),
    ("'qg=='^^xsd:base64Binary", "'qw=='^^xsd:base64Binary", "ftf", "---"),
    ("'AA'^^xsd:hexBinary", "'qg=='^^xsd:base64Binary", "---", "---"),
    ("'0'^^xsd:hexBinary", "'0A'^^xsd:hexBinary", "---", "---"),
    // Times.
    ("'2000-01-01T00:00:00Z'^^xsd:dateTime", "'2000-01-01Z'^^xsd:date", "f--", "f--"),
    ("'2000-01-01T00:00:00Z'^^xsd:dateTime", "'2000-01-01T00:00:00Z'^^xsd:dateTimeStamp", "tff", "---"),
    ("'2000-01-01'^^xsd:date", "'2000-01-02'^^xsd:date", "ftf", "ftf"),
    ("'2000-13-01'^^xsd:date", "'2000-01-02'^^xsd:date", "---", "---"),
    ("'2000-13-01'^^xsd:date", "'2000-01-02T00:00:00'^^xsd:dateTime", "---", "---"),
    ("'2000-13-01T00:00:00'^^xsd:dateTime", "'2000-01-02'^^xsd:date", "---", "---"),
    ("'2000-01-01Z'^^xsd:date", "1", "---", "f--"),
    ("'2000-01-01Z'^^xsd:date", "'2000-01-01Z'", "---", "f--"),
    ("'P1M'^^xsd:yearMonthDuration", "'P30D'^^xsd:dayTimeDuration", "f--", "---"),
    ("'P0M'^^xsd:yearMonthDuration", "'PT0S'^^xsd:dayTimeDuration", "tff", "---"),
    ("'2000'^^xsd:gYear", "'2001'^^xsd:gYear", "ftf", "---"),
    ("'2000'^^xsd:gYear", "'2000-01'^^xsd:gYearMonth", "---", "---"),
    // Numbers, booleans and strings.
    ("1", "1.0", "tff", "tff"),
    ("1", "true", "---", "f--"),
    ("1", "'1'", "---", "f--"),
    ("true", "'true'", "---", "f--"),
    ("true", "'1'^^xsd:boolean", "tff", "tff"),
    ("true", "'maybe'^^xsd:boolean", "---", "---"),
    ("'perhaps'^^xsd:boolean", "'maybe'^^xsd:boolean", "---", "---"),
    ("'1.5'^^xsd:integer", "1.5", "---", "---"),
    ("'1.5'^^xsd:integer", "'x'^^xsd:decimal", "---", "---"),
    ("'NaN'^^xsd:double", "'NaN'^^xsd:double", "fff", "fff"),
    ("'NaN'^^xsd:double", "'NaN'^^xsd:float", "fff", "fff"),
    ("'NaN'^^xsd:double", "1", "fff", "fff"),
    ("'nan'^^xsd:double", "1", "---", "---"),
    // IRIs and blank nodes differ from every literal.
    (":a", ":b", "f--", "f--"),
    (":a", "'http://ex/a'", "f--", "f--"),
    (":a", "'http://ex/a'^^xsd:anyURI", "f--", "f--"),
    (":a", "'a'^^:type", "f--", "f--"),
    (":a", "'x'^^xsd:integer", "f--", "f--"),
    ("BNODE()", "'a'", "f--", "f--"),
    ("BNODE()", "BNODE()", "f--", "f--"),
    ("BNODE()", ":a", "f--", "f--"),
    // Triple terms are equal if their parts are. A part without an answer leaves none.
    ("<<(:a :b 1)>>", "<<(:a :b 01)>>", "t--", "t--"),
    ("<<(:a :b 1)>>", "<<(:a :b 2)>>", "f--", "f--"),
    ("<<(:a :b 1)>>", "<<(:a :c 01)>>", "f--", "f--"),
    ("<<(:a :b 1)>>", "<<(:c :b 01)>>", "f--", "f--"),
    ("<<(:a :b 'a'^^:type)>>", "<<(:a :b 'a'^^:type)>>", "t--", "t--"),
    ("<<(:a :b 'a'^^:type)>>", "<<(:a :b 'b'^^:type)>>", "---", "---"),
    ("<<(:a :b 'a'^^:type)>>", "<<(:c :b 'b'^^:type)>>", "---", "---"),
    ("<<(:a :b 'a'^^:type)>>", "<<(:c :b 'a'^^:type)>>", "f--", "f--"),
    ("<<(:a :b '2000-01-01T00:00:00Z'^^xsd:dateTime)>>", "<<(:a :b '2000-01-01Z'^^xsd:date)>>", "f--", "f--"),
    ("<<(:a :b 'a'@en)>>", "<<(:a :b 'a'@en--ltr)>>", "f--", "---"),
    ("<<(:a :b 1)>>", "1", "f--", "f--"),
    ("<<(:a :b 1)>>", ":a", "f--", "f--"),
];

/// `NaN` differs from itself, but the triple terms that hold it are the same value.
const NAN_IN_TRIPLE_TERMS: &[(&str, &str, &str)] = &[
    ("<<(:a :b 'NaN'^^xsd:double)>>", "<<(:a :b 'NaN'^^xsd:double)>>", "t--"),
    ("<<(:a :b 'NaN'^^xsd:double)>>", "<<(:a :b 'NaN'^^xsd:float)>>", "t--"),
    ("<<(:a :b 'NaN'^^xsd:double)>>", "<<(:c :b 'NaN'^^xsd:float)>>", "f--"),
    ("<<(:a :b 'NaN'^^xsd:double)>>", "<<(:a :b 1)>>", "f--"),
];

fn answers(graph: &Graph, a: &str, b: &str, budget: &QueryBudget) -> String {
    let query = format!(
        "PREFIX : <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
         SELECT ({a} = {b} AS ?equal) ({a} < {b} AS ?less) ({a} > {b} AS ?greater)
                ({a} != {b} AS ?other) ({a} >= {b} AS ?not_less) ({a} <= {b} AS ?not_greater) {{}}"
    );
    let result = query_with_budget(graph, &query, budget).unwrap_or_else(|e| panic!("{a} {b}: {e}"));
    let cells: Vec<char> = result.rows[0]
        .iter()
        .map(|cell| match cell {
            None => '-',
            Some(oxrdf::Term::Literal(l)) if l.value() == "true" => 't',
            Some(oxrdf::Term::Literal(l)) if l.value() == "false" => 'f',
            other => panic!("{a} {b}: {other:?}"),
        })
        .collect();
    let [equal, less, greater, other, not_less, not_greater] = cells[..] else { panic!("{cells:?}") };
    let not = |c| if c == 't' { 'f' } else if c == 'f' { 't' } else { '-' };
    assert_eq!(other, not(equal), "{a} != {b}");
    let or = |c| if less == '-' { '-' } else if c == 't' || equal == 't' { 't' } else { 'f' };
    assert_eq!((not_greater, not_less), (or(less), or(greater)), "{a} <= {b}, {a} >= {b}");
    [equal, less, greater].into_iter().collect()
}

fn check(a: &str, b: &str, expected: &str, budget: &QueryBudget) {
    let graph = Graph::load_str("", "ttl").unwrap();
    assert_eq!(answers(&graph, a, b, budget), expected, "{a} and {b}");
    let swapped: String = [0, 2, 1].map(|i| expected.as_bytes()[i] as char).into_iter().collect();
    assert_eq!(answers(&graph, b, a, budget), swapped, "{b} and {a}");
}

#[test]
fn unlike_values_differ_or_have_no_answer() {
    for (a, b, usual, _) in CASES {
        check(a, b, usual, &QueryBudget::unlimited());
    }
    for (a, b, usual) in NAN_IN_TRIPLE_TERMS {
        check(a, b, usual, &QueryBudget::unlimited());
    }
}

#[cfg(feature = "canonical-answers")]
#[test]
fn canonical_answers_know_the_values_of_the_datatypes_they_name() {
    let budget = QueryBudget { canonical_answers: true, ..QueryBudget::unlimited() };
    for (a, b, _, canonical) in CASES {
        check(a, b, canonical, &budget);
    }
}
