//! An expression has the same value wherever a query uses it.
//!
//! The engine evaluates expressions in several ways: compiled for each row, straight from the
//! algebra in aggregates and in joins with a condition, with quick answers from cached numbers
//! and times, and over whole columns. Here each condition is asked in all these places, for
//! pairs of values where a quick answer goes wrong most easily.

use sparq_core::Graph;
use sparq_engine::{QueryBudget, QueryResult, query_with_budget};
use std::collections::BTreeMap;
use std::fmt::Write;

const PREFIXES: &str = "PREFIX : <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

const NUMBERS: [&str; 30] = [
    "0",
    "1",
    "-1",
    "0.1",
    "-0.0",
    "9007199254740992",
    "9007199254740993",
    "-9007199254740992",
    "-9007199254740993",
    "9007199254740993.0",
    "9223372036854775807",
    "9223372036854775808",
    "-9223372036854775808",
    "-9223372036854775809",
    "-9223372036854775808.0",
    "170141183460469231731687303715884105727",
    "-170141183460469231731687303715884105728",
    "170141183460469231731687303715884105728",
    "0.1e0",
    "9007199254740992e0",
    "9.223372036854775808e18",
    "\"NaN\"^^xsd:double",
    "\"-INF\"^^xsd:float",
    "\"0.1\"^^xsd:float",
    "\"16777217\"^^xsd:float",
    "16777217",
    "\"01\"^^xsd:byte",
    "\"1.5\"^^xsd:integer",
    // The next float after 1, and a decimal that rounds to it, though the nearest double is the
    // middle between the two floats and rounds to 1.
    "\"1.0000001\"^^xsd:float",
    "1.0000000596046447753906250001",
];

const TIMES: [&str; 14] = [
    "\"2000-01-01T00:00:00Z\"^^xsd:dateTime",
    "\"2000-01-01T02:00:00+02:00\"^^xsd:dateTime",
    "\"2000-01-01T00:00:00\"^^xsd:dateTime",
    "\"2000-01-01T00:00:00.0000000000001Z\"^^xsd:dateTime",
    "\"2000-01-01T13:59:59\"^^xsd:dateTime",
    "\"2000-01-01T14:00:01\"^^xsd:dateTime",
    "\"1999-12-31T09:00:00\"^^xsd:dateTime",
    "\"2000-01-01\"^^xsd:date",
    "\"2000-01-01Z\"^^xsd:date",
    "\"2000-01-02Z\"^^xsd:date",
    "\"2000-13-01\"^^xsd:date",
    "\"00:00:00Z\"^^xsd:time",
    "\"P1D\"^^xsd:dayTimeDuration",
    "\"PT24H\"^^xsd:dayTimeDuration",
];

const OTHERS: [&str; 25] = [
    "true",
    "false",
    "\"1\"^^xsd:boolean",
    "\"yes\"^^xsd:boolean",
    "\"a\"",
    "\"b\"",
    "\"a\"@en",
    "\"a\"@de",
    "\"a\"@en--ltr",
    "\"a\"@EN--rtl",
    "\"a\"^^:type",
    "\"b\"^^:type",
    ":a",
    "\"http://ex/a\"",
    "\"\"",
    "\"a\"^^xsd:anyURI",
    "\"b\"^^xsd:anyURI",
    "\"0a\"^^xsd:hexBinary",
    "\"0A\"^^xsd:hexBinary",
    "<<( :a :p 1 )>>",
    "<<( :a :p 01 )>>",
    "<<( :b :p 1 )>>",
    "<<( :a :p \"a\"^^:type )>>",
    "<<( :b :p \"b\"^^:type )>>",
    "<<( :a :p \"NaN\"^^xsd:float )>>",
];

/// Every pair within a family, and each value beside one of another family.
fn pairs() -> Vec<(&'static str, &'static str)> {
    let mut pairs = Vec::new();
    for family in [&NUMBERS[..], &TIMES, &OTHERS] {
        pairs.extend(family.iter().flat_map(|&a| family.iter().map(move |&b| (a, b))));
    }
    let across = [NUMBERS[1], NUMBERS[18], TIMES[0], TIMES[8], OTHERS[0], OTHERS[4], OTHERS[10], OTHERS[12]];
    for a in NUMBERS.into_iter().step_by(5).chain(TIMES).chain(OTHERS) {
        pairs.extend(across.iter().flat_map(|&b| [(a, b), (b, a)]));
    }
    pairs
}

/// Where the operands come from: one part gives `?r` and `?a`, the other `?r` and `?b`.
struct Source {
    name: &'static str,
    graph: Graph,
    left: String,
    right: String,
}

fn stored(pairs: &[(&str, &str)]) -> Source {
    let mut turtle = "@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n".to_owned();
    for (i, (a, b)) in pairs.iter().enumerate() {
        writeln!(turtle, ":r{i} :left {a} ; :right {b} .").unwrap();
    }
    let graph = Graph::load_str(&turtle, "ttl").unwrap();
    Source { name: "stored", graph, left: "?r :left ?a .".into(), right: "?r :right ?b .".into() }
}

/// The values are written in the query. None is in the data, so the query has to keep them.
fn written(pairs: &[(&str, &str)]) -> Source {
    let table = |variable: &str, cell: &dyn Fn(&(&str, &str)) -> String| {
        let rows: String = pairs.iter().enumerate().map(|(i, pair)| format!("(:r{i} {})", cell(pair))).collect();
        format!("VALUES (?r {variable}) {{ {rows} }}")
    };
    Source {
        name: "written",
        graph: Graph::load_str("", "ttl").unwrap(),
        left: table("?a", &|pair| pair.0.to_owned()),
        right: table("?b", &|pair| pair.1.to_owned()),
    }
}

/// The value of a condition for each row, by the name of the row: `t`, `f` or `-` for an error.
type Answers = BTreeMap<String, char>;

fn text(term: &Option<oxrdf::Term>) -> String {
    match term {
        None => "-".into(),
        Some(oxrdf::Term::Literal(l)) => l.value().into(),
        Some(term) => term.to_string(),
    }
}

struct Asked<'a> {
    source: &'a Source,
    budget: &'a QueryBudget,
    canonical: bool,
    rows: usize,
}

impl Asked<'_> {
    fn run(&self, query: &str) -> QueryResult {
        query_with_budget(&self.source.graph, &format!("{PREFIXES}{query}"), self.budget)
            .unwrap_or_else(|e| panic!("{query}: {e}"))
    }

    /// Rows of `?r ?v`, where `?v` is a boolean, 1 or 0, or unbound.
    fn values(&self, query: &str) -> Answers {
        let value = |term| match text(term).as_str() {
            "true" | "1" => 't',
            "false" | "0" => 'f',
            "-" => '-',
            other => panic!("{other} in {query}"),
        };
        self.run(query).rows.iter().map(|row| (text(&row[0]), value(&row[1]))).collect()
    }

    /// The rows that `query` keeps for the condition, and those that it keeps for its negation.
    fn kept(&self, condition: &str, query: impl Fn(&str) -> String) -> Answers {
        let mut answers: Answers = (0..self.rows).map(|i| (format!("<http://ex/r{i}>"), '-')).collect();
        for (condition, value) in [(condition.to_owned(), 't'), (format!("!({condition})"), 'f')] {
            for row in self.run(&query(&condition)).rows {
                let old = answers.insert(text(&row[0]), value);
                assert_eq!(old, Some('-'), "{condition} and its negation are both true");
            }
        }
        answers
    }

    /// The answers of [`Self::kept`] for a query that leaves out the rows with a true condition.
    fn left_out(&self, condition: &str, query: impl Fn(&str) -> String) -> Answers {
        let mut answers: Answers = (0..self.rows).map(|i| (format!("<http://ex/r{i}>"), '-')).collect();
        for (condition, value) in [(condition.to_owned(), 't'), (format!("!({condition})"), 'f')] {
            let mut out: Vec<String> = answers.keys().cloned().collect();
            let rows = self.run(&query(&condition)).rows;
            let kept: std::collections::BTreeSet<_> = rows.iter().map(|row| text(&row[0])).collect();
            out.retain(|r| !kept.contains(r));
            for r in out {
                assert_eq!(answers.insert(r, value), Some('-'), "{condition} and its negation are both true");
            }
        }
        answers
    }

    fn check(&self, e: &str) {
        let Source { left: l, right: r, .. } = self.source;
        let expected = self.values(&format!("SELECT ?r ({e} AS ?v) {{ {l} {r} }}"));
        assert_eq!(expected.len(), self.rows);
        let mut places: Vec<(&str, Answers)> = vec![
            ("FILTER", self.kept(e, |e| format!("SELECT ?r {{ {l} {r} FILTER({e}) }}"))),
            ("FILTER beside another", self.kept(e, |e| format!("SELECT ?r {{ {l} {r} FILTER(isIRI(?r) && {e}) }}"))),
            ("BIND", self.values(&format!("SELECT ?r ?v {{ {l} {r} BIND({e} AS ?v) }}"))),
            ("IF", self.values(&format!("SELECT ?r (IF({e}, 1, 0) AS ?v) {{ {l} {r} }}"))),
            ("HAVING", self.kept(e, |e| format!("SELECT ?r {{ {l} {r} }} GROUP BY ?r ?a ?b HAVING({e})"))),
            ("SAMPLE", self.values(&format!("SELECT ?r (SAMPLE({e}) AS ?v) {{ {l} {r} }} GROUP BY ?r"))),
            ("MIN", self.values(&format!("SELECT ?r (MIN({e}) AS ?v) {{ {l} {r} }} GROUP BY ?r"))),
            ("SUM", self.values(&format!("SELECT ?r (SUM(IF({e}, 1, 0)) AS ?v) {{ {l} {r} }} GROUP BY ?r"))),
            ("OPTIONAL", self.kept(e, |e| format!("SELECT ?r {{ {l} OPTIONAL {{ {r} FILTER({e}) }} FILTER(BOUND(?b)) }}"))),
            ("no OPTIONAL", self.left_out(e, |e| format!("SELECT ?r {{ {l} OPTIONAL {{ {r} FILTER({e}) }} FILTER(!BOUND(?b)) }}"))),
            ("EXISTS without them", self.kept(e, |e| format!("SELECT ?r {{ {l} {r} FILTER EXISTS {{ VALUES ?x {{ 1 }} FILTER({e}) }} }}"))),
        ];
        // Elsewhere the engine evaluates the whole pattern of EXISTS again for each row.
        if self.source.name == "stored" && !self.canonical {
            places.push(("EXISTS", self.kept(e, |e| format!("SELECT ?r {{ {l} FILTER EXISTS {{ {r} FILTER({e}) }} }}"))));
            places.push((
                "NOT EXISTS",
                self.left_out(e, |e| format!("SELECT ?r {{ {l} FILTER NOT EXISTS {{ {r} FILTER({e}) }} }}")),
            ));
        }
        for (place, answers) in places {
            let wrong: Vec<_> = expected.iter().filter(|(r, value)| answers.get(*r) != Some(value)).take(5).collect();
            assert!(wrong.is_empty(), "{e} in {place}, {}: {wrong:?}", self.source.name);
            assert_eq!(answers.len(), self.rows, "{e} in {place}");
        }
        let order = self.run(&format!("SELECT ?r {{ {l} {r} }} ORDER BY ({e})"));
        let order: Vec<char> = order.rows.iter().map(|row| expected[&text(&row[0])]).collect();
        let rank = |value: &char| "-ft".find(*value);
        assert!(order.is_sorted_by_key(rank), "{e} in ORDER BY, {}", self.source.name);
        assert_eq!(order.len(), self.rows);
    }
}

/// Asks each condition for every `step`th pair.
fn check(step: usize, conditions: &[&str]) {
    let pairs: Vec<_> = pairs().into_iter().step_by(step).collect();
    let mut budgets = vec![(false, QueryBudget::unlimited())];
    if cfg!(feature = "canonical-answers") {
        budgets.push((true, QueryBudget { canonical_answers: true, ..QueryBudget::unlimited() }));
    }
    for source in [stored(&pairs), written(&pairs)] {
        for (canonical, budget) in &budgets {
            // Canonical answers compare the values themselves, wherever these come from.
            if *canonical && source.name == "written" {
                continue;
            }
            for condition in conditions {
                Asked { source: &source, budget, canonical: *canonical, rows: pairs.len() }.check(condition);
            }
        }
    }
}

#[test]
fn equality() {
    check(1, &["?a = ?b", "?a != ?b", "?a IN (?b, 1)", "sameTerm(?a, ?b)"]);
}

#[test]
fn order() {
    check(1, &["?a < ?b", "?a <= ?b", "?a > ?b", "?a >= ?b"]);
}

#[test]
fn signs() {
    check(3, &["-(?a) < ?b", "-(?a) = -(?b)", "+(?a) >= ?b", "-(-(?a)) = ?b"]);
}

#[test]
fn sums() {
    check(3, &["?a + 0 = ?b", "?a - ?b < 0.5", "?a * 1.0 > ?b", "-(?a + 1) <= ?b"]);
}

#[test]
fn logic() {
    check(3, &["?a < ?b || ?a = ?b", "?a <= ?b && ?b <= ?a", "IF(?a = ?b, ?a < ?b, ?a > ?b)", "COALESCE(?a < ?b, ?a = ?b)"]);
}

#[test]
fn constants() {
    check(1, &[
        "?a = \"a\"@en",
        "?a != \"a\"@en--ltr",
        "?a != <<( :a :p \"b\"^^:type )>>",
        "?a = 9007199254740993",
        "?a < 0.1",
        "-9223372036854775808 >= ?a",
        "?a <= \"2000-01-01T00:00:00Z\"^^xsd:dateTime",
        "?a = \"2000-01-01Z\"^^xsd:date",
        "?a IN (:a, \"b\", 16777217, \"b\"^^:type)",
        "\"a\"^^xsd:anyURI < ?a",
    ]);
}

/// Functions with a value of any kind. An aggregate evaluates its argument in its own way.
#[test]
fn functions() {
    let pairs: Vec<_> = pairs().into_iter().step_by(4).collect();
    let mut expressions: Vec<String> = [
        "STR", "LANG", "DATATYPE", "IRI", "ABS", "CEIL", "FLOOR", "ROUND", "STRLEN", "UCASE", "LCASE",
        "ENCODE_FOR_URI", "YEAR", "MONTH", "DAY", "HOURS", "MINUTES", "SECONDS", "TIMEZONE", "TZ", "MD5", "isIRI",
        "isBLANK", "isLITERAL", "isNUMERIC", "LANGDIR", "hasLANG", "hasLANGDIR", "isTRIPLE", "SUBJECT", "PREDICATE",
        "OBJECT", "xsd:string", "xsd:boolean", "xsd:integer", "xsd:decimal", "xsd:float", "xsd:double", "xsd:dateTime",
        "xsd:date", "BOUND", "-", "+", "!",
    ]
    .iter()
    .map(|f| format!("{f}(?a)"))
    .collect();
    for f in ["CONCAT", "CONTAINS", "STRSTARTS", "STRENDS", "STRBEFORE", "STRAFTER", "STRDT", "STRLANG", "SUBSTR", "LANGMATCHES"] {
        expressions.push(format!("{f}(?a, ?b)"));
    }
    if cfg!(feature = "regex") {
        expressions.extend(["REGEX(STR(?a), STR(?b), \"q\")".into(), "REPLACE(?a, \"[0-9]\", STR(?b))".into()]);
    }
    for operator in ["+", "-", "*", "/"] {
        expressions.push(format!("?a {operator} ?b"));
    }
    expressions.extend(
        ["IF(?a, ?a, ?b)", "COALESCE(?a + 1, ?b)", "TRIPLE(:s, :p, ?a)", "TRIPLE(?a, ?b, ?a)", "STRDT(STR(?a), DATATYPE(?b))"]
            .map(String::from),
    );
    let budget = QueryBudget::unlimited();
    for source in [stored(&pairs), written(&pairs)] {
        let Source { left: l, right: r, .. } = &source;
        let asked = Asked { source: &source, budget: &budget, canonical: false, rows: pairs.len() };
        let terms = |query: String| -> BTreeMap<String, String> {
            let show = |term: &Option<oxrdf::Term>| term.as_ref().map_or("-".into(), |t| t.to_string());
            asked.run(&query).rows.iter().map(|row| (text(&row[0]), show(&row[1]))).collect()
        };
        for e in &expressions {
            let expected = terms(format!("SELECT ?r ({e} AS ?v) {{ {l} {r} }}"));
            assert_eq!(expected.len(), pairs.len(), "{e}");
            for (place, query) in [
                ("BIND", format!("SELECT ?r ?v {{ {l} {r} BIND({e} AS ?v) }}")),
                ("BIND before a filter", format!("SELECT ?r ?v {{ {l} {r} BIND({e} AS ?v) FILTER(isIRI(?r)) }}")),
                ("SAMPLE", format!("SELECT ?r (SAMPLE({e}) AS ?v) {{ {l} {r} }} GROUP BY ?r")),
                ("SAMPLE of COALESCE", format!("SELECT ?r (SAMPLE(COALESCE({e})) AS ?v) {{ {l} {r} }} GROUP BY ?r")),
                ("GROUP BY", format!("SELECT ?r ?v {{ {l} {r} }} GROUP BY ?r ({e} AS ?v)")),
            ] {
                let answers = terms(query);
                let wrong: Vec<_> = expected
                    .iter()
                    .filter(|(r, value)| answers.get(*r) != Some(value))
                    .map(|(r, value)| (r, value, answers.get(r)))
                    .take(5)
                    .collect();
                assert!(wrong.is_empty(), "{e} in {place}, {}: {wrong:?}", source.name);
            }
        }
    }
}
