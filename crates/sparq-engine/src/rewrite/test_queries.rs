//! Random queries, and the answers before and after all rewrites.
use super::rewrite_query_ref;
use crate::{construct_prepared, query_prepared, PreparedQuery};
use spargebra::{Query, SparqlParser};
use sparq_core::Graph;

pub(super) fn parse(q: &str) -> Query {
    SparqlParser::new()
        .with_prefix("", "http://ex/")
        .unwrap()
        .parse_query(q)
        .unwrap_or_else(|e| panic!("{q}: {e}"))
}

/// A query as text, with short names for the variables that the parser made up.
pub(super) fn text(q: &Query) -> String {
    let mut text = q.to_string().replace("http://ex/", "");
    let made_up =
        |w: &str| (30..=32).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_hexdigit());
    while let Some(name) = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|w| made_up(w))
        .map(str::to_string)
    {
        text = text.replace(&name, "new");
    }
    text.replace("  ", " ")
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }
    fn one<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }
}

const POOL: [&str; 6] = ["?a", "?b", "?c", "?d", "?e", "?f"];

const CONSTANTS: [&str; 30] = [
    "1",
    "2",
    "-3",
    "0",
    "2.50",
    "1e0",
    "true",
    "false",
    "\"\"",
    "\"a\"",
    "\"Bc\"",
    "\"1\"",
    "\" 7 \"",
    "\"true\"",
    "\"a\"@en",
    "\"b\"@en-GB",
    "\"http://ex/n1\"",
    "\"01\"^^integer>",
    "\"x\"^^integer>",
    "\"-0\"^^double>",
    "\"NaN\"^^double>",
    "\"INF\"^^float>",
    "\"0\"^^boolean>",
    "\"9223372036854775807\"^^integer>",
    "\"2020-02-29T10:00:00Z\"^^dateTime>",
    "\"2020-02-29\"^^date>",
    "\"P1D\"^^dayTimeDuration>",
    ":n1",
    ":n2",
    "\"c\"^^other>",
];

const FUNCTIONS: [&str; 19] = [
    "STR",
    "LANG",
    "DATATYPE",
    "IRI",
    "ABS",
    "CEIL",
    "FLOOR",
    "ROUND",
    "STRLEN",
    "UCASE",
    "LCASE",
    "ENCODE_FOR_URI",
    "YEAR",
    "MONTH",
    "DAY",
    "isIRI",
    "isBLANK",
    "isLITERAL",
    "isNUMERIC",
];

const FUNCTIONS_OF_TWO: [&str; 11] = [
    "CONCAT",
    "LANGMATCHES",
    "SUBSTR",
    "CONTAINS",
    "STRSTARTS",
    "STRENDS",
    "STRBEFORE",
    "STRAFTER",
    "STRLANG",
    "STRDT",
    "sameTerm",
];

const TYPES: [&str; 8] = [
    "string", "boolean", "integer", "decimal", "double", "float", "dateTime", "date",
];

/// Random query text. New variables get numbers, because BIND needs a fresh one.
struct Text {
    r: Random,
    new: usize,
}

impl Text {
    fn var(&mut self) -> String {
        if self.new > 0 && self.r.below(4) == 0 {
            return format!("?v{}", self.r.below(self.new));
        }
        self.r.one(&POOL).to_string()
    }
    fn fresh(&mut self) -> String {
        self.new += 1;
        format!("?v{}", self.new - 1)
    }
    fn triple(&mut self) -> String {
        let s = self.r.one(&POOL);
        let o = if self.r.below(8) == 0 {
            self.r.one(&[":n1", ":n2", "3"])
        } else {
            self.r.one(&POOL)
        };
        format!("{s} {} {o} .", self.r.one(&[":p", ":q", ":r"]))
    }
    /// An expression without variables. Many are errors.
    fn constant(&mut self, depth: usize) -> String {
        const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
        if depth == 0 {
            return self.r.one(&CONSTANTS).replace("^^", &format!("^^<{XSD}"));
        }
        let (a, b) = (self.constant(depth - 1), self.constant(depth - 1));
        match self.r.below(9) {
            0 => format!("({a} {} {b})", self.r.one(&["+", "-", "*", "/"])),
            1 => format!(
                "({a} {} {b})",
                self.r.one(&["=", "!=", "<", "<=", ">", ">=", "&&", "||"])
            ),
            2 => format!("{}({a})", self.r.one(&["-", "+", "!", "!!"])),
            3 => format!("{}({a}, {b})", self.r.one(&FUNCTIONS_OF_TWO)),
            4 | 5 => format!("{}({a})", self.r.one(&FUNCTIONS)),
            6 | 7 => format!("<{XSD}{}>({a})", self.r.one(&TYPES)),
            _ => {
                let c = self.constant(0);
                match self.r.below(4) {
                    0 => format!("IF({a}, {b}, {c})"),
                    1 => format!("COALESCE({a}, {b}, {c})"),
                    2 => format!("({a} IN ({b}, {c}))"),
                    _ => format!("SUBSTR({a}, {b}, {c})"),
                }
            }
        }
    }
    fn condition(&mut self, depth: usize) -> String {
        let (a, b) = (self.var(), self.var());
        match self.r.below(19) {
            15 => {
                let c = self.constant(1);
                format!("({a} {} {c})", self.r.one(&["<", ">=", "=", "!="]))
            }
            16 => format!(
                "{}(STR({a}) {})",
                self.r.one(&["", "", "", "!"]),
                self.r.one(&[
                    "= \"http://ex/n1\"",
                    "= STR(:n2)",
                    "IN (\"http://ex/n1\", STR(:n3))",
                    "= \"1\"",
                    "!= \"http://ex/n1\"",
                ])
            ),
            17 => {
                let c = self.condition(depth.saturating_sub(1));
                match self.r.below(5) {
                    0 => format!("(({c}) = {})", self.r.one(&["true", "false"])),
                    1 => format!("(({c}) != {})", self.r.one(&["true", "false"])),
                    2 => format!("IF({c}, true, false)"),
                    3 => format!("!!({c})"),
                    _ => format!("(({c}) = ({a} > 1))"),
                }
            }
            18 => {
                let (c, d) = (self.condition(0), self.constant(1));
                match self.r.below(3) {
                    0 => format!("({c} {} {d})", self.r.one(&["&&", "||"])),
                    1 => format!("({d} {} {c})", self.r.one(&["&&", "||"])),
                    _ => format!("IF({d}, {c}, {a})"),
                }
            }
            0 => format!("BOUND({a})"),
            1 => format!("!BOUND({a})"),
            2 => format!("{a} != {b}"),
            3 => format!("{a} = {b}"),
            4 => format!("STR({a}) < STR({b})"),
            5 => format!(
                "{a} {} {}",
                self.r.one(&["<", ">=", "=", "!="]),
                self.r.one(&["1", "2", ":n1"])
            ),
            6 => format!("{a} + {b} > 1"),
            7 => format!("{a} {} (:n1, 2, {b})", self.r.one(&["IN", "NOT IN"])),
            8 => format!(
                "COALESCE({a} > 1, {b} > 1, {})",
                self.r.one(&["false", "true", "?a"])
            ),
            9 => format!("IF({a} = {b}, {a} > 1, {b} != :n2)"),
            10 => format!("sameTerm({a}, {})", self.r.one(&[":n1", ":n3", "?b"])),
            11 | 12 if depth > 0 => {
                let (c, d) = (self.condition(depth - 1), self.condition(depth - 1));
                format!("({c} {} {d})", self.r.one(&["&&", "||"]))
            }
            13 if depth > 0 => format!("!({})", self.condition(depth - 1)),
            14 if depth > 0 => format!("NOT EXISTS {{ {} }}", self.group(depth - 1)),
            _ => format!("isIRI({a})"),
        }
    }
    fn group(&mut self, depth: usize) -> String {
        let mut text = self.triple();
        for _ in 0..self.r.below(4) {
            let inner = if depth > 0 {
                self.group(depth - 1)
            } else {
                self.triple()
            };
            text += &match self.r.below(16) {
                14 => {
                    let c = self.constant(1);
                    format!(" BIND({c} AS {})", self.fresh())
                }
                15 => {
                    let c = self.constant(0);
                    format!(" VALUES {} {{ {c} }}", self.fresh())
                }
                0 | 1 => self.triple(),
                2..=4 => format!(" OPTIONAL {{ {inner} }}"),
                5 => format!(" OPTIONAL {{ {inner} FILTER({}) }}", self.condition(0)),
                6 => {
                    let other = self.triple();
                    format!(" {{ {inner} }} UNION {{ {other} }}")
                }
                7 => format!(" MINUS {{ {inner} }}"),
                8 => format!(" FILTER({})", self.condition(depth)),
                9 => {
                    let (a, b) = (self.var(), self.var());
                    let e = match self.r.below(3) {
                        0 => format!("CONCAT(STR({a}), STR({b}))"),
                        1 => format!("IF({a} = {b}, {a}, 1)"),
                        _ => a,
                    };
                    format!(" BIND({e} AS {})", self.fresh())
                }
                10 if depth > 0 => format!(" {{ {} }}", self.select(depth - 1)),
                10 => format!(
                    " VALUES ({} {}) {{ (:n1 UNDEF) (:n2 3) (UNDEF :n1) }}",
                    "?a", "?c"
                ),
                11 => format!(" LATERAL {{ {} }}", self.select(depth.saturating_sub(1))),
                12 => {
                    let graph = self.r.one(&["?a", "?e", ":g1"]);
                    format!(" GRAPH {graph} {{ {inner} }}")
                }
                _ => {
                    let condition = self.condition(depth);
                    format!(" OPTIONAL {{ {inner} }} FILTER({condition})")
                }
            };
        }
        text
    }
    fn select(&mut self, depth: usize) -> String {
        let vars = |s: &mut Self| {
            let n = 1 + s.r.below(3);
            let start = s.r.below(POOL.len() - n + 1);
            POOL[start..start + n].join(" ")
        };
        let body = if depth > 0 && self.r.below(4) == 0 {
            self.select(depth - 1)
        } else {
            self.group(depth)
        };
        if self.r.below(3) > 0 {
            let vars = vars(self);
            let e = if self.r.below(5) == 0 {
                let a = self.var();
                format!("(STR({a}) AS {})", self.fresh())
            } else {
                String::new()
            };
            let order = if self.r.below(4) == 0 {
                format!("ORDER BY {}", self.var())
            } else {
                String::new()
            };
            let limit = if self.r.below(8) == 0 {
                " LIMIT 1000"
            } else {
                ""
            };
            return format!(
                "SELECT {} {vars} {e} {{ {body} }} {order}{limit}",
                self.r.one(&["", "DISTINCT", "DISTINCT", "REDUCED"])
            );
        }
        let mut aggregates = String::new();
        for _ in 0..1 + self.r.below(3) {
            let a = self.var();
            let e = match self.r.below(7) {
                0 => "COUNT(*)".to_string(),
                1 => format!("COUNT({a})"),
                2 | 3 => format!("COUNT(DISTINCT {a})"),
                4 => format!("MIN(STR({a}))"),
                5 => "COUNT(DISTINCT *)".to_string(),
                _ => format!("MAX(STR({a}))"),
            };
            aggregates += &format!(" ({e} AS {})", self.fresh());
        }
        if self.r.below(3) == 0 {
            return format!("SELECT {aggregates} {{ {body} }}");
        }
        let vars = vars(self);
        let having = match self.r.below(6) {
            0 | 1 => format!("HAVING({})", self.condition(0)),
            2 => {
                let key = vars.split(' ').next().unwrap();
                format!(
                    "HAVING({key} = {})",
                    self.r.one(&[":n1", ":n2", "1", ":none"])
                )
            }
            _ => String::new(),
        };
        format!("SELECT {vars} {aggregates} {{ {body} }} GROUP BY {vars} {having}")
    }
    fn query(&mut self) -> String {
        self.new = 0;
        match self.r.below(8) {
            0 => format!("ASK {{ {} }}", self.group(2)),
            1 => {
                let group = self.group(2);
                let (a, b) = (self.var(), self.var());
                let extra = self.r.one(&["", "", "?a :y [] ."]);
                format!("CONSTRUCT {{ {a} :x {b} . {extra} }} {{ {group} }}")
            }
            _ => self.select(2),
        }
    }
}

fn answer(graph: &Graph, q: &Query) -> Result<Vec<String>, String> {
    let construct = matches!(q, Query::Construct { .. });
    let q = PreparedQuery::from(q.clone());
    let mut rows: Vec<String> = if construct {
        // Blank nodes only count.
        let node = |t: &oxrdf::Term| {
            if t.is_blank_node() {
                "_".to_string()
            } else {
                t.to_string()
            }
        };
        construct_prepared(graph, &q)?
            .iter()
            .map(|t| format!("{} {} {}", t.subject, t.predicate, node(&t.object)))
            .collect()
    } else {
        query_prepared(graph, &q)?
            .rows
            .iter()
            .map(|r| format!("{r:?}"))
            .collect()
    };
    rows.sort();
    Ok(rows)
}

/// The number of runs, and what makes the queries.
fn random() -> (usize, Text) {
    let number = |name, default| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let (runs, seed) = (number("REWRITE_RUNS", 3000), number("REWRITE_SEED", 1));
    let seed = (seed as u64).wrapping_mul(0x2545_f491_4f6c_dd1d);
    let r = Random(0x9e37_79b9_7f4a_7c15 ^ seed);
    (runs, Text { r, new: 0 })
}

/// The computed value is the same term, also if another function reads it.
#[test]
fn random_constants_keep_their_values() {
    let graph = Graph::default();
    let (runs, mut text) = random();
    let (mut with_value, mut total) = (0, 0);
    for _ in 0..runs * 3 {
        let depth = 1 + text.r.below(3);
        let (e, f) = (text.constant(depth), text.r.one(&FUNCTIONS));
        let q = format!("SELECT * {{ BIND({e} AS ?a) BIND({f}(?a) AS ?b) BIND(?a = 1 AS ?c) }}");
        let raw = SparqlParser::new()
            .with_prefix("", "http://ex/")
            .unwrap()
            .parse_query(&q);
        let Ok(raw) = raw else { continue };
        let expected = answer(&graph, &raw).unwrap();
        total += 1;
        with_value += usize::from(!expected[0].starts_with("[None"));
        let Some(new) = rewrite_query_ref(&raw) else {
            continue;
        };
        assert_eq!(expected, answer(&graph, &new).unwrap(), "{q}\n{new}");
    }
    assert!(with_value * 6 > total, "{with_value} of {total}");
}

#[test]
fn random_queries_keep_their_answers() {
    let (runs, mut text) = random();
    let (mut changed, mut with_rows) = (0, 0);
    let mut graph = Graph::default();
    for run in 0..runs {
        if run % 100 == 0 {
            let mut data = String::from("@prefix : <http://ex/> .\n");
            for i in 0..24 {
                let object = if text.r.below(4) == 0 {
                    text.r.below(4).to_string()
                } else {
                    format!(":n{}", text.r.below(5))
                };
                // Some triples are in named graphs too.
                let graph = [":g1", ":g2", ":n1"].get(i / 3);
                let (open, close) = graph.map_or(("", ""), |_| ("{", "}"));
                data += &format!(
                    "{} {open} :n{} {} {object} . {close}\n",
                    graph.unwrap_or(&""),
                    text.r.below(5),
                    text.r.one(&[":p", ":q", ":r"])
                );
            }
            graph = Graph::load_dataset(&data, "trig").unwrap();
        }
        let q = text.query();
        let raw = SparqlParser::new()
            .with_prefix("", "http://ex/")
            .unwrap()
            .parse_query(&q);
        let Ok(raw) = raw else { continue };
        let Some(new) = rewrite_query_ref(&raw) else {
            continue;
        };
        let (expected, found) = (answer(&graph, &raw), answer(&graph, &new));
        let (Ok(expected), Ok(found)) = (&expected, &found) else {
            assert!(expected.is_err(), "{q}\n{new}\n{found:?}");
            continue;
        };
        assert_eq!(expected, found, "{q}\n{new}");
        changed += 1;
        with_rows += usize::from(!expected.is_empty());
    }
    assert!(
        changed * 5 > runs && with_rows * 3 > changed,
        "{changed} changed, {with_rows} with rows"
    );
}
