//! `=`, `!=` and `IN` by the rules of SPARQL 1.1 and 1.2, for every pair of these terms.

use sparq_core::Graph;
use sparq_engine::{query, query_with_budget, EqualitySemantics, PreparedQuery, QueryBudget};

const PREFIXES: &str = "PREFIX : <http://e/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

/// What the test knows about a term.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// A well-formed literal: its value space, and a name for its value there.
    Value(&'static str, &'static str),
    /// Not even equal to itself, except within a triple term.
    NaN,
    /// An ill-formed literal. `true` if SPARQL 1.1 has no result for it and a language-tagged
    /// one either (#3902).
    IllFormed(bool),
    /// A datatype that the engine doesn't know, or whose text it doesn't check.
    Unknown,
    Node,
    /// A triple term, with its predicate and the kind and text of its object.
    Triple(&'static str, &'static (Kind, &'static str)),
}
use Kind::*;

const ONE: (Kind, &str) = (Value("number", "1"), "1");
const NESTED: (Kind, &str) = (Triple(":p", &(NaN, "'NaN'^^xsd:double")), "nested");

const TERMS: &[(Kind, &str)] = &[
    ONE,
    (Value("number", "1"), "1.0"),
    (Value("number", "1"), "'1'^^xsd:float"),
    (Value("number", "1"), "'1'^^xsd:unsignedByte"),
    (Value("number", "2"), "2e0"),
    (Value("number", "big"), "99999999999999999999"),
    (NaN, "'NaN'^^xsd:double"),
    (NaN, "'NaN'^^xsd:float"),
    (Value("string", "a"), "'a'"),
    (Value("string", "1"), "'1'"),
    (Value("string", ""), "''"),
    (Value("boolean", "true"), "true"),
    (Value("boolean", "true"), "'1'^^xsd:boolean"),
    (Value("boolean", "false"), "false"),
    (Value("dateTime", "2020"), "'2020-01-01T00:00:00Z'^^xsd:dateTime"),
    (Value("dateTime", "2020"), "'2020-01-01T01:00:00+01:00'^^xsd:dateTimeStamp"),
    (Value("dateTime", "2021"), "'2021-01-01T00:00:00Z'^^xsd:dateTime"),
    (Value("date", "2020"), "'2020-01-01Z'^^xsd:date"),
    (Value("time", "0"), "'00:00:00Z'^^xsd:time"),
    (Value("time", "1"), "'01:00:00Z'^^xsd:time"),
    (Value("gYear", "2020"), "'2020Z'^^xsd:gYear"),
    (Value("gYearMonth", "2020"), "'2020-01Z'^^xsd:gYearMonth"),
    (Value("gMonth", "1"), "'--01Z'^^xsd:gMonth"),
    (Value("gMonthDay", "1"), "'--01-01Z'^^xsd:gMonthDay"),
    (Value("gDay", "1"), "'---01Z'^^xsd:gDay"),
    (Value("duration", "12 months"), "'P1Y'^^xsd:duration"),
    (Value("duration", "12 months"), "'P12M'^^xsd:yearMonthDuration"),
    (Value("duration", "1 day"), "'PT24H'^^xsd:dayTimeDuration"),
    (Value("hexBinary", "0"), "'00'^^xsd:hexBinary"),
    (Value("hexBinary", "255"), "'ff'^^xsd:hexBinary"),
    (Value("hexBinary", "255"), "'FF'^^xsd:hexBinary"),
    (Value("base64Binary", "0"), "'AA=='^^xsd:base64Binary"),
    (Value("anyURI", "a"), "'a'^^xsd:anyURI"),
    (Value("anyURI", "1"), "'1'^^xsd:anyURI"),
    (Value("language", "a en"), "'a'@en"),
    (Value("language", "a en"), "'a'@EN"),
    (Value("language", "a de"), "'a'@de"),
    (Value("language", "a en ltr"), "'a'@en--ltr"),
    (Value("language", "a en rtl"), "'a'@en--rtl"),
    (Value("language", "a en rtl"), "'a'@EN--rtl"),
    (IllFormed(false), "'x'^^xsd:integer"),
    (IllFormed(false), "'300'^^xsd:byte"),
    (IllFormed(false), "'x'^^xsd:boolean"),
    (IllFormed(true), "'x'^^xsd:dateTime"),
    (IllFormed(true), "'x'^^xsd:date"),
    (IllFormed(true), "'x'^^xsd:gYear"),
    (IllFormed(true), "'x'^^xsd:hexBinary"),
    (Unknown, "'a'^^:unknown"),
    (Unknown, "'b'^^:unknown"),
    (Unknown, "'a'^^xsd:token"),
    (Node, ":p"),
    (Node, "_:b"),
    (Triple(":p", &ONE), "<<( :s :p 1 )>>"),
    (Triple(":p", &(Value("number", "1"), "1.0")), "<<( :s :p 1.0 )>>"),
    (Triple(":q", &ONE), "<<( :s :q 1 )>>"),
    (Triple(":p", &(Value("string", "a"), "'a'")), "<<( :s :p 'a' )>>"),
    (Triple(":q", &(IllFormed(false), "'x'^^xsd:integer")), "<<( :s :q 'x'^^xsd:integer )>>"),
    (Triple(":p", &(NaN, "'NaN'^^xsd:double")), "<<( :s :p 'NaN'^^xsd:double )>>"),
    (Triple(":p", &NESTED), "<<( :s :p <<( :s :p 'NaN'^^xsd:double )>> )>>"),
    (Triple(":p", &(Value("language", "a en ltr"), "'a'@en--ltr")), "<<( :s :p 'a'@en--ltr )>>"),
    (Triple(":p", &(Value("language", "a en rtl"), "'a'@en--rtl")), "<<( :s :p 'a'@en--rtl )>>"),
];

/// `=` as the two versions define it. `None` is an error.
fn equal((x, x_text): (Kind, &str), (y, y_text): (Kind, &str), draft: bool) -> Option<bool> {
    match (x, y) {
        (Triple(p, a), Triple(q, b)) => {
            let objects = if (a.0, b.0) == (NaN, NaN) { Some(true) } else { equal(*a, *b, draft) };
            objects.map(|same| same && p == q)
        }
        (NaN, NaN) => Some(false),
        _ if x_text == y_text => Some(true),
        (Triple(..) | Node, _) | (_, Triple(..) | Node) => Some(false),
        (IllFormed(_), _) | (_, IllFormed(_)) if draft => None,
        (IllFormed(false), Value("language", _)) | (Value("language", _), IllFormed(false)) => Some(false),
        (IllFormed(_), _) | (_, IllFormed(_)) => None,
        (Unknown, Value("language", _)) | (Value("language", _), Unknown) => Some(false),
        (Unknown, _) | (_, Unknown) => None,
        (NaN, Value("number", _)) | (Value("number", _), NaN) => Some(false),
        (NaN, Value(space, _)) | (Value(space, _), NaN) => {
            (draft || space == "language").then_some(false)
        }
        (Value(s, a), Value(t, b)) if s == t => Some(a == b),
        (Value(s, _), Value(t, _)) => {
            let known = s == "language"
                || t == "language"
                || matches!((s, t), ("date", "dateTime") | ("dateTime", "date"));
            (draft || known).then_some(false)
        }
    }
}

fn show(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "true",
        Some(false) => "false",
        None => "error",
    }
}

fn graph() -> Graph {
    let mut data = "PREFIX : <http://e/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n".to_string();
    for (i, (_, text)) in TERMS.iter().enumerate() {
        data += &format!(":t{i} :v {text} ; :w {text} ; :n {i} .\n");
    }
    Graph::load_str(&data, "turtle").unwrap()
}

/// The numbers of the two terms, and then the other columns as text.
fn rows(graph: &Graph, text: &str) -> Vec<(usize, usize, Vec<String>)> {
    let result = query(graph, text).unwrap_or_else(|e| panic!("{e}: {text}"));
    let plain = |cell: &Option<oxrdf::Term>| match cell {
        Some(oxrdf::Term::Literal(l)) => l.value().to_string(),
        Some(term) => term.to_string(),
        None => "error".to_string(),
    };
    result
        .rows
        .iter()
        .map(|row| {
            let cells: Vec<String> = row.iter().map(plain).collect();
            (cells[0].parse().unwrap(), cells[1].parse().unwrap(), cells[2..].to_vec())
        })
        .collect()
}

const VERSIONS: [(&str, bool); 4] =
    [("", false), ("VERSION '1.1' ", false), ("VERSION '1.2' ", true), ("VERSION '1.2-basic' ", true)];
const PAIRS: &str = "?a :v ?x ; :n ?i . ?b :w ?y ; :n ?j";

#[test]
fn every_operator_gives_the_defined_result() {
    let graph = graph();
    for (version, draft) in VERSIONS {
        let text = format!(
            "{version}{PREFIXES} SELECT ?i ?j (?x = ?y AS ?eq) (?x != ?y AS ?ne) (?x IN (?y) AS ?in)
             (?x NOT IN (?y) AS ?not) (IF(true, ?x, 0) = IF(true, ?y, 0) AS ?computed) {{ {PAIRS} }}"
        );
        let rows = rows(&graph, &text);
        assert_eq!(rows.len(), TERMS.len() * TERMS.len());
        for (i, j, got) in rows {
            let (x, y) = (TERMS[i], TERMS[j]);
            let eq = equal(x, y, draft);
            let (eq, ne) = (show(eq), show(eq.map(|eq| !eq)));
            assert_eq!(got, [eq, ne, eq, ne, eq], "{version}{} = {}", x.1, y.1);
        }
    }
}

#[test]
fn filters_keep_the_defined_rows() {
    let graph = graph();
    let all = || (0..TERMS.len()).flat_map(|i| (0..TERMS.len()).map(move |j| (i, j)));
    for (version, draft) in VERSIONS {
        for (test, wanted) in [
            ("?x = ?y", Some(true)),
            ("?x != ?y", Some(false)),
            ("!(?x != ?y)", Some(true)),
            ("?x NOT IN (?y)", Some(false)),
            ("!(?x IN (?y, ?y))", Some(false)),
            ("COALESCE(?x = ?y, 'error') = 'error'", None),
        ] {
            for pattern in [
                format!("{PAIRS} FILTER({test})"),
                format!("{PAIRS} OPTIONAL {{ ?a :n ?i FILTER({test}) BIND(1 AS ?found) }} FILTER(BOUND(?found))"),
                format!("?a :v ?x ; :n ?i . ?c :n ?j FILTER EXISTS {{ ?c :w ?y FILTER({test}) }}"),
            ] {
                let text = format!("{version}{PREFIXES} SELECT ?i ?j {{ {pattern} }}");
                let mut got: Vec<_> = rows(&graph, &text).into_iter().map(|(i, j, _)| (i, j)).collect();
                got.sort();
                let want: Vec<_> =
                    all().filter(|&(i, j)| equal(TERMS[i], TERMS[j], draft) == wanted).collect();
                assert_eq!(got, want, "{text}");
            }
        }
    }
}

#[test]
fn a_constant_compares_like_a_stored_term() {
    let graph = graph();
    for (version, draft) in VERSIONS {
        for (j, y) in TERMS.iter().enumerate().filter(|(_, y)| y.1 != "_:b") {
            for (test, wanted) in [
                (format!("?x = {}", y.1), true),
                (format!("{} != ?x", y.1), false),
                (format!("?x IN ({})", y.1), true),
                (format!("?x NOT IN ({0}, {0})", y.1), false),
            ] {
                let text = format!("{version}{PREFIXES} SELECT ?i ?i {{ ?a :v ?x ; :n ?i FILTER({test}) }}");
                let text = text.replacen("?i ?i", "?i (0 AS ?j)", 1);
                let mut got: Vec<_> = rows(&graph, &text).into_iter().map(|(i, _, _)| i).collect();
                got.sort();
                let want: Vec<_> = (0..TERMS.len())
                    .filter(|&i| equal(TERMS[i], TERMS[j], draft) == Some(wanted))
                    .collect();
                assert_eq!(got, want, "{text}");
            }
        }
    }
}

#[test]
fn the_option_selects_the_rule() {
    let graph = graph();
    let text = format!("{PREFIXES} SELECT * {{ ?a :v ?x FILTER(?x != 1 && isLiteral(?x)) }}");
    let budget = |rule| QueryBudget { equality_semantics: Some(rule), ..Default::default() };
    let count = |text: &str, rule| query_with_budget(&graph, text, &budget(rule)).map(|r| r.rows.len());
    let expected = |draft| {
        let literals = TERMS.iter().filter(|(kind, _)| !matches!(kind, Node | Triple(..)));
        literals.filter(|&&y| equal(ONE, y, draft) == Some(false)).count()
    };
    let (old, new) = (expected(false), expected(true));
    assert!(old < new);
    use EqualitySemantics::{Draft20261222, Rec2013};
    assert_eq!(count(&text, Rec2013), Ok(old));
    assert_eq!(count(&text, Draft20261222), Ok(new));
    for (label, rule, wrong) in [("1.1", Rec2013, Draft20261222), ("1.2", Draft20261222, Rec2013)] {
        let text = format!("VERSION '{label}' {text}");
        let error = "SPARQL VERSION contradicts explicit equality semantics";
        assert_eq!(count(&text, wrong).unwrap_err(), error);
        let prepared = PreparedQuery::parse(&text).unwrap();
        assert_eq!(prepared.resolve_equality_semantics(None), Ok(rule));
        assert_eq!(prepared.resolve_equality_semantics(Some(rule)), Ok(rule));
        assert_eq!(prepared.resolve_equality_semantics(Some(wrong)).unwrap_err(), error);
    }
    // A result cache keeps the rules apart.
    #[cfg(feature = "result-cache")]
    {
        let cache = sparq_engine::ResultCache::new(8);
        let prepared = PreparedQuery::parse(&text).unwrap();
        for (rule, rows) in [(Rec2013, old), (Draft20261222, new), (Rec2013, old)] {
            let found = cache.get_or_eval_prepared(&graph, &prepared, 1, &budget(rule)).unwrap();
            assert_eq!(found.rows.len(), rows, "{rule:?}");
        }
    }
    // An update follows it too.
    for (version, added) in [("", old), ("VERSION '1.2' ", new)] {
        let insert = text.replace("SELECT *", "INSERT { ?a :found ?x } WHERE");
        let updated = sparq_engine::update(&graph, &format!("{version}{insert}")).unwrap();
        assert_eq!(updated.len(), graph.len() + added);
    }
}

/// Large results are filtered in blocks and on several threads.
#[test]
fn many_rows_follow_the_rule_too() {
    let value = |i: usize| match i % 4 {
        0 => format!("{}", i % 7),
        1 => format!("'{}'", i % 7),
        2 => "'x'^^xsd:integer".to_string(),
        _ => format!("'{}'@en", i % 7),
    };
    let mut data = "PREFIX : <http://e/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n".to_string();
    let n = 40_000;
    for i in 0..n {
        data += &format!(":s{i} :v {} .\n", value(i));
    }
    let graph = Graph::load_str(&data, "turtle").unwrap();
    let count = |version: &str, test: &str| {
        let text = format!("{version}{PREFIXES} SELECT ?s {{ ?s :v ?x FILTER({test}) }}");
        query(&graph, &text).unwrap().rows.len()
    };
    let threes = (0..n).filter(|i| i % 4 == 0 && i % 7 == 3).count();
    let strings = (0..n).filter(|i| i % 4 == 1 && i % 7 == 3).count();
    for (version, other, ill) in [("", 0, n / 4), ("VERSION '1.2' ", n / 4, 0)] {
        assert_eq!(count(version, "?x = 3"), threes);
        assert_eq!(count(version, "?x != 3"), n / 4 - threes + other + n / 4);
        assert_eq!(count(version, "?x != '3'"), n / 4 - strings + other + n / 4);
        // The ill-formed numbers differ from text with a language in SPARQL 1.1 only.
        assert_eq!(count(version, "?x != '3'@de"), 3 * n / 4 - n / 4 * usize::from(ill == 0) + n / 4);
    }
}
