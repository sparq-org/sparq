use super::exists_join::{BATCHED, CANCEL_AT, PAIRS, POLLED};
use super::exists_join_tests::{check, rows, Random};
use super::exists_sorted::{Tree, EAGER, SORTED};
use super::*;
use std::sync::atomic::AtomicBool;

/// Values that are next to each other, of all kinds that have an order and some that don't.
const VALUES: &[&str] = &[
    "0", "1", "2", "3", "-1", "01", "1.0", "1.5", "2.50", "-0.0", "0.1", "16777216", "16777217", "16777218",
    "9007199254740992", "9007199254740993", "9007199254740994", "9007199254740995.5", "9223372036854775807",
    "9223372036854775808", "170141183460469231731687303715884105727", "170141183460469231731687303715884105728",
    "99999999999999999999999999999999999999999999", "0.30000000000000000000000000000000000000000000001",
    "-9223372036854775808", "-9223372036854775809", "9.223372036854775807", "0.1234567890123456789",
    "1.0000000000000000000000000000000000000000000",
    "-170141183460469231731687303715884105727", "85070591730234615865843651857942052864",
    "1e0", "2.0e0", "0.1e0", "-0.0e0", "16777217e0", "9007199254740992e0", "9007199254740994e0", "1e300",
    "\"NaN\"^^xsd:double", "\"INF\"^^xsd:double", "\"-INF\"^^xsd:double", "\"NaN\"^^xsd:float", "\"INF\"^^xsd:float",
    "\"1\"^^xsd:float", "\"0.1\"^^xsd:float", "\"16777216\"^^xsd:float", "\"16777217\"^^xsd:float",
    "\"9.007199e15\"^^xsd:float", "\"1\"^^xsd:byte", "\"300\"^^xsd:byte", "\"x\"^^xsd:integer", "\"1.0\"^^xsd:integer",
    "true", "false", "\"1\"^^xsd:boolean", "\"0\"^^xsd:boolean", "\"yes\"^^xsd:boolean",
    "\"\"", "\"a\"", "\"b\"", "\"B\"", "\"ab\"", "\"é\"", "\"1\"", "\"a\"@en", "\"a\"@EN", "\"b\"@en", "\"a\"@en--ltr",
    "\"a\"@fr", "\"c\"@fr",
    "\"2020-01-01T00:00:00Z\"^^xsd:dateTime", "\"2020-01-01T01:00:00+01:00\"^^xsd:dateTime",
    "\"2020-01-01T00:00:00\"^^xsd:dateTime", "\"2020-01-01T13:00:00\"^^xsd:dateTime",
    "\"2020-01-01T15:00:00\"^^xsd:dateTime", "\"2020-01-02T00:00:00Z\"^^xsd:dateTime",
    "\"2020-01-01T00:00:00.5Z\"^^xsd:dateTime", "\"2020-01-01T00:00:00.5000000001Z\"^^xsd:dateTime",
    "\"2020-01-01T00:00:00Z\"^^xsd:dateTimeStamp", "\"2020-01-01T00:00:00\"^^xsd:dateTimeStamp",
    "\"2020-13-01T00:00:00Z\"^^xsd:dateTime", "\"-0044-03-15T00:00:00Z\"^^xsd:dateTime",
    "\"2020-01-01\"^^xsd:date", "\"2020-01-01Z\"^^xsd:date", "\"2020-01-02\"^^xsd:date", "\"2020-01-01+14:00\"^^xsd:date",
    "\"12:00:00\"^^xsd:time", "\"13:00:00\"^^xsd:time", "\"2020\"^^xsd:gYear", "\"2021\"^^xsd:gYear",
    "\"P1D\"^^xsd:duration", "\"PT24H\"^^xsd:dayTimeDuration", "\"0a\"^^xsd:hexBinary", "\"0A\"^^xsd:hexBinary",
    "\"a\"^^:type", "\"b\"^^:type", ":a", ":b", "_:c", "_:d", "<<( :a :p 1 )>>", "<<( :a :p 1.0 )>>",
];

/// Equal values that are written in different ways, among names.
const EQUAL: &[&str] = &[
    ":a", ":b", ":c", "_:c", "1", "1.0", "2", "true", "\"1\"^^xsd:boolean", "false", "\"0\"^^xsd:boolean",
];

/// Numbers whose sums need more digits than there are, or are not numbers.
const FAR: &[&str] = &[
    "0", "1", "-1", "2.5", "1e0", "\"1\"^^xsd:float", "\"INF\"^^xsd:double", "\"-INF\"^^xsd:double", "\"INF\"^^xsd:float",
    "9223372036854775807", "-9223372036854775809", "0.1234567890123456789", "1e300", "-1e300",
    "170141183460469231731687303715884105727", "-170141183460469231731687303715884105727",
    "170141183460469231731687303715884105720", "1.0000000000000000000000000000000000000000000",
];

/// Times on days next to each other, some with a time zone.
const TIMES: &[&str] = &[
    "\"2020-01-01T00:00:00Z\"^^xsd:dateTime", "\"2020-01-01T02:00:00+02:00\"^^xsd:dateTime",
    "\"2020-01-01T00:00:00\"^^xsd:dateTime", "\"2020-01-01T12:00:00\"^^xsd:dateTime",
    "\"2020-01-02T00:00:00Z\"^^xsd:dateTime", "\"2020-01-02T00:00:00\"^^xsd:dateTime",
    "\"2020-01-01\"^^xsd:date", "\"2020-01-01Z\"^^xsd:date", "\"2020-01-02\"^^xsd:date", "\"2020-01-03Z\"^^xsd:date",
];

/// `?s` has a key and up to two values. They are few, so that many are equal.
fn graph(random: &mut Random) -> Graph {
    let mut ttl = String::from("@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n");
    // Usually values that can be compared with each other.
    let from = random.below(VALUES.len());
    let some = [VALUES.len(), 25, 10][random.below(3)];
    let list: &[&str] = [&[], &[], &[], EQUAL, FAR, TIMES][random.below(6)];
    let keys = [2, 12][random.below(2)];
    for i in 0..keys {
        ttl += &format!(":k{i} a :Key .\n");
    }
    for i in 0..45 {
        let mut value = || {
            if list.is_empty() {
                VALUES[(from + random.below(some)) % VALUES.len()]
            } else {
                random.pick(list)
            }
        };
        let (a, b, c) = (value(), value(), value());
        let kind = random.pick(&["o", "o", "w", "w", "w"]);
        ttl += &format!(":s{i} :{kind}k :k{} ; :{kind} {a} .\n", random.below(keys));
        if random.below(8) != 0 {
            ttl += &format!(":s{i} :{kind}2 {b} .\n");
        }
        if random.below(8) == 0 {
            ttl += &format!(":s{i} :{kind}2 {c} .\n");
        }
    }
    Graph::load_str(&ttl, "turtle").unwrap()
}

fn value(random: &mut Random, one: &'static str, two: &'static str) -> String {
    let v = if random.below(4) == 0 { two } else { one };
    let f = random.pick(&[
        "", "", "", "", "", "", "", "", "STR", "LCASE", "STRLEN", "ABS", "YEAR", "DATATYPE", "LANG", "xsd:double",
        "xsd:float", "xsd:decimal", "xsd:string", "xsd:date", "xsd:boolean", "xsd:integer", "ROUND", "CEIL",
    ]);
    if f.is_empty() { v.to_owned() } else { format!("{f}({v})") }
}

fn outer_value(random: &mut Random) -> String {
    let v = value(random, "?o", "?o2");
    match random.below(14) {
        0 => format!("({v} + {})", random.pick(&["1", "0.5", "1e0", "?o2", "9223372036854775807"])),
        1 => format!("(?o - {v})"),
        2 => format!("({v} / {})", random.pick(&["3", "0", "0e0", "?o2"])),
        3 => format!("IRI(CONCAT(\"http://ex/\", STR({v})))"),
        4 => format!("CONCAT(STR({v}), \"\")"),
        // The other side also reads the group.
        5 => format!("({v} + ?v2)"),
        6 => format!("CONCAT(STR({v}), STR(?v2))"),
        7 => format!("({v} > 1)"),
        _ => v,
    }
}

/// A sum or a difference of a value of the group and an outer one.
fn moved(random: &mut Random) -> String {
    let v = value(random, "?v", "?v2");
    let o = match random.below(16) {
        0 => "(?o + ?v2)".to_owned(),
        1 => "?v2".to_owned(),
        _ => value(random, "?o", "?o2"),
    };
    let d = match random.below(6) {
        0 => format!("{v} + {o}"),
        1 => format!("{o} + {v}"),
        2 => format!("{o} - {v}"),
        3 => return format!("CONCAT(STR({v}), STR({o}))"),
        _ => format!("{v} - {o}"),
    };
    if random.below(4) == 0 { format!("ABS({d})") } else { format!("({d})") }
}

fn condition(random: &mut Random) -> String {
    let op = random.pick(&["<", "<=", ">", ">=", "=", "=", "<", ">", "!="]);
    if random.below(4) == 0 {
        let x = random.pick(&["0", "1", "0.5", "1.0e0", "\"0.1\"^^xsd:float", "1e300", "?o", "?o2", "-1", "9223372036854775807", "STR(?o)", "\"1\""]);
        let d = moved(random);
        return if random.below(3) == 0 { format!("{x} {op} {d}") } else { format!("{d} {op} {x}") };
    }
    let (a, b) = (value(random, "?v", "?v2"), outer_value(random));
    let (a, b) = if random.below(3) == 0 { (b, a) } else { (a, b) };
    format!("{a} {op} {b}")
}

fn query(random: &mut Random) -> String {
    let inner = random.pick(&["?t :w ?v ; :w2 ?v2", "?t :w ?v OPTIONAL { ?t :w2 ?v2 }", "?t :wk ?k ; :w ?v ; :w2 ?v2"]);
    let outer = if inner.contains("?k") && random.below(2) == 0 {
        // Each value with each group, so that a wrong answer isn't hidden by another match.
        "?s :o ?o ; :o2 ?o2 . ?k a :Key"
    } else {
        random.pick(&["?s :o ?o", "?s :o ?o ; :o2 ?o2", "?s :ok ?k ; :o ?o OPTIONAL { ?s :o2 ?o2 }"])
    };
    let conditions: Vec<_> = (0..1 + random.below(3)).map(|_| condition(random)).collect();
    let mut filter = conditions.join(" && ");
    if random.below(6) == 0 {
        filter += " && ?s != ?t";
    }
    let mut bind = String::new();
    if random.below(6) == 0 {
        let value = if random.below(4) == 0 { value(random, "?v", "?v2") } else { moved(random) };
        bind = format!("BIND({value} AS ?d)");
        filter += random.pick(&[" && ?d > 0", " && ?d < 1", " && ?d = 1", " && ?d >= ?o", " && ABS(?d) <= 1"]);
    }
    let not = random.pick(&["", "NOT "]);
    format!(
        "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT * {{ {outer} FILTER {not}EXISTS {{ {inner} {bind} FILTER({filter}) }} }}"
    )
}

struct Eager;

impl Eager {
    fn new() -> Self {
        EAGER.set(true);
        SORTED.set(0);
        Eager
    }
}

impl Drop for Eager {
    fn drop(&mut self) {
        EAGER.set(false);
    }
}

/// Each outer value with each single value of a list, and with three of them.
#[test]
fn small_groups_agree_with_one_evaluation_for_each_solution() {
    let _eager = Eager::new();
    let mut random = Random::new(1);
    let tags = ["\"a\"@en", "\"b\"@EN", "\"b\"@en", "\"a\"@en--ltr", "\"b\"@en--ltr", "\"a\"@fr", "\"b\""];
    let compared = ["?v = ?o", "?v < ?o", "?v >= ?o"];
    let computed = [
        "?v - ?o > ?o",
        "?o - ?v <= ?o",
        "1 > ?o + ?v",
        "?v - ?o = 0",
        // The sums that are too long for a decimal become doubles, which can equal the bound.
        "?v + ?o > ?o",
        "?v + ?o > 170141183460469231731687303715884105719",
        "ABS(?v - ?o) <= 1",
        "ABS(?v - ?o) > 1",
        "ABS(?o - ?v) = 1",
        "?v = ?o + 1",
        "?v < ?o + 9223372036854775807",
        "?v > ?o + \"1.0000000000000000000000000000000000000000000\"^^xsd:decimal",
        "?v = (?o > 0)",
        // The other operand also reads the group.
        "?v + ?v2 > ?o",
        "?v2 - ?v < ?o",
        "?v - (?o + ?v2) < 1",
        "?v = ?o + ?v2",
        "CONCAT(STR(?v), STR(?o)) = CONCAT(STR(?o), \"1\")",
    ];
    for (values, conditions) in [
        (EQUAL, &compared[..]),
        (TIMES, &compared),
        (&tags, &compared),
        (FAR, &compared),
        (FAR, &computed),
    ] {
        let mut ttl = String::from("@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n");
        for (i, value) in values.iter().enumerate() {
            ttl += &format!(":s{i} :o {value} . :t{i} a :Group ; :has [ :w {value} ; :w2 {} ] .\n", random.pick(values));
        }
        for i in values.len()..values.len() + 30 {
            ttl += &format!(":t{i} a :Group .\n");
            for _ in 0..3 {
                let (a, b) = (random.pick(values), random.pick(values));
                ttl += &format!(":t{i} :has [ :w {a} ; :w2 {b} ] .\n");
            }
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        for condition in conditions {
            let inner = format!("?t :has ?x . ?x :w ?v ; :w2 ?v2 FILTER({condition})");
            let q = format!("PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT * {{ ?s :o ?o . ?t a :Group FILTER EXISTS {{ {inner} }} }}");
            assert_eq!(check(&g, &q), 1, "{condition}");
        }
    }
}

#[test]
fn sorted_groups_agree_with_one_evaluation_for_each_solution() {
    let rounds = std::env::var("EXISTS_SORTED_ROUNDS").map_or(20, |n| n.parse().unwrap());
    let first = std::env::var("EXISTS_SORTED_SEED").map_or(0, |n| n.parse().unwrap());
    let _eager = Eager::new();
    let mut planned = 0;
    let mut answers = 0;
    for seed in first..first + rounds {
        let mut random = Random::new(seed);
        let g = graph(&mut random);
        for _ in 0..20 {
            let q = query(&mut random);
            planned += check(&g, &q);
            answers += rows(&g, &q).len();
        }
    }
    let sorted = SORTED.get();
    assert!(sorted > 5 * rounds as usize && answers > 50 * rounds as usize, "{planned} {sorted} {answers}");
}

/// `n` solutions with a number, a text and a period each, in no order.
fn numbers(n: usize) -> Graph {
    let mut ttl = String::from("@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n");
    for i in 0..n {
        let j = i * 7919 % n;
        ttl += &format!(
            ":s{i} :a {} ; :b {} ; :c {}.5 ; :n \"name{j}\" ; :m \"name{i}\" ; :from {} ; :to {} ; :k :k{} .\n",
            n + j,
            2 * n + j,
            n + j,
            10 * j,
            10 * j + 5,
            i % 2,
        );
    }
    Graph::load_str(&ttl, "turtle").unwrap()
}

/// The answers, the pairs whose conditions were tested and the groups that were sorted.
fn count(g: &Graph, body: &str) -> (usize, usize, usize) {
    PAIRS.set(0);
    SORTED.set(0);
    BATCHED.set(0);
    let answers = rows(g, &format!("SELECT * {{ {body} }}")).len();
    assert_eq!(BATCHED.get(), 1, "{body}");
    (answers, PAIRS.get(), SORTED.get())
}

#[test]
fn a_group_is_sorted_once_enough_pairs_were_tested() {
    let n = 700;
    let g = numbers(n);
    for (body, answers) in [
        ("?s :b ?o FILTER NOT EXISTS { ?t :a ?v FILTER(?v > ?o) }", n),
        ("?s :b ?o FILTER NOT EXISTS { ?t :a ?v FILTER(?o <= ?v) }", n),
        ("?s :a ?o FILTER NOT EXISTS { ?t :b ?v FILTER(?v < ?o) }", n),
        ("?s :a ?o FILTER NOT EXISTS { ?t :b ?v FILTER(?o >= ?v) }", n),
        ("?s :a ?o FILTER NOT EXISTS { ?t :c ?v FILTER(?v = ?o) }", n),
        ("?s :n ?o FILTER EXISTS { ?t :m ?v FILTER(?o = ?v) }", n),
        ("?s :n ?o FILTER EXISTS { ?t :m ?v FILTER(CONCAT(?v, \"0\") = CONCAT(?o, \"0\")) }", n),
        ("?s :from ?o FILTER NOT EXISTS { ?t :from ?v FILTER(?v > ?o && ?v < ?o + 10) }", n),
        ("?s :from ?o FILTER NOT EXISTS { ?t :from ?v FILTER(?v - ?o > 0 && 10 > ?v - ?o) }", n),
        ("?s :from ?o FILTER NOT EXISTS { ?t :from ?v FILTER(ABS(?o - ?v) < 10 && ?t != ?s) }", n),
        ("?s :from ?o FILTER NOT EXISTS { ?t :to ?v FILTER(ABS(?v - ?o) <= 4.5) }", n),
        ("?s :from ?o FILTER EXISTS { ?t :to ?v FILTER(?o - ?v = -5) }", n),
        ("?s :b ?o FILTER NOT EXISTS { ?t :a ?v BIND(?v - ?o AS ?d) FILTER(?d > 0) }", n),
        ("?s :from ?o FILTER NOT EXISTS { ?t :to ?v BIND(ABS(?v - ?o) AS ?d) FILTER(?d < 5) }", n),
        ("?s :n ?o FILTER NOT EXISTS { ?t :m ?v BIND(UCASE(?v) AS ?d) FILTER(?d >= ?o) }", n),
        ("?s :b ?o FILTER NOT EXISTS { ?t :a ?v FILTER(-1 >= ?o - ?v) }", n),
        ("?s :b ?o FILTER NOT EXISTS { ?t :a ?v FILTER(1 + ?v > ?o + 1) }", n),
        // Periods that overlap, and a value within a period.
        ("?s :from ?o ; :to ?p FILTER NOT EXISTS { ?t :from ?v ; :to ?w FILTER(?t != ?s && ?v < ?p && ?w > ?o) }", n),
        ("?s :to ?o FILTER EXISTS { ?t :from ?v ; :to ?w FILTER(?o >= ?v && ?o < ?w) }", 0),
    ] {
        let (found, pairs, sorted) = count(&g, body);
        assert_eq!((found, sorted), (answers, 1), "{body}");
        assert!((8 * n..12 * n).contains(&pairs), "{pairs} pairs: {body}");
    }
    // Two groups, each with half of the solutions.
    let (found, pairs, sorted) = count(&g, "?s :k ?k ; :b ?o FILTER NOT EXISTS { ?t :k ?k ; :a ?v FILTER(?v > ?o) }");
    assert_eq!((found, sorted), (n, 2));
    assert!(pairs < 12 * n, "{pairs}");
    // Most solutions have a match among the first ones.
    let (found, pairs, sorted) = count(&g, "?s :a ?o FILTER EXISTS { ?t :b ?v FILTER(?v > ?o) }");
    assert_eq!((found, pairs, sorted), (n, n, 0));
}

#[test]
fn a_small_group_is_never_sorted() {
    for (n, expected) in [(31, 0), (32, 1)] {
        let mut ttl = String::from("@prefix : <http://ex/> .\n");
        for i in 0..100 {
            ttl += &format!(":s{i} :b 100 .\n");
        }
        for i in 0..n {
            ttl += &format!(":s{i} :a {i} .\n");
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let (found, _, sorted) = count(&g, "?s :b ?o FILTER NOT EXISTS { ?t :a ?v FILTER(?v > ?o) }");
        assert_eq!((found, sorted), (100, expected));
    }
}

/// Too many kinds of values, or too much text to hold.
#[test]
fn a_group_that_is_not_sorted_is_tested_in_pairs() {
    let pairs = |tags: usize, text: usize| {
        let mut ttl = String::from("@prefix : <http://ex/> .\n");
        for i in 0..100 {
            let text = "x".repeat(text);
            ttl += &format!(":s{i} :a \"b{text}{i}\"@en-tag{:05} ; :b \"a\"@en-tag{:05} .\n", i % tags, i % tags);
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let body = "?s :b ?o FILTER NOT EXISTS { ?t :a ?v FILTER(UCASE(?v) <= UCASE(?o)) }";
        let (found, pairs, _) = count(&g, body);
        assert_eq!(found, 100);
        pairs
    };
    assert!(pairs(64, 0) < 1000);
    assert_eq!(pairs(65, 0), 10000);
    assert!(pairs(1, 160 << 10) < 1000);
    assert_eq!(pairs(1, 170 << 10), 10000);
}

/// Reading a group for all solutions costs more than an evaluation for each of a few.
#[test]
fn a_few_solutions_do_not_read_a_large_join_for_an_equality() {
    let mut ttl = String::from("@prefix : <http://ex/> .\n");
    for i in 0..200 {
        ttl += &format!(":t{i} :type :c{} ; :name \"n{i}\" .\n", i % 2);
        ttl += &format!(":u{i} :likes :c{} .\n", i % 2);
    }
    for i in 0..30 {
        ttl += &format!(":s{i} :of \"n{}\" .\n", 6 * i);
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let batched = |outer: &str, inner: &str| {
        let q = format!("SELECT * {{ {outer} FILTER EXISTS {{ {inner} FILTER(?n = ?o) }} }}");
        check(&g, &q)
    };
    let few = "{ SELECT * { ?s :of ?o } LIMIT 7 }";
    assert_eq!(batched("?s :of ?o", "?t :name ?n"), 1);
    assert_eq!(batched(few, "?t :name ?n"), 0);
    assert_eq!(batched("{ SELECT * { ?s :of ?o } LIMIT 8 }", "?t :name ?n"), 1);
    // Each of the 200 names is in 100 solutions of the group.
    let join = "?t :name ?n ; :type ?c . ?u :likes ?c .";
    assert_eq!(batched("?s :of ?o", join), 0);
    assert_eq!(batched("?s :of ?o", "{ ?t :name ?n } UNION { ?n :absent ?t }"), 1);
    assert_eq!(batched(few, "{ ?t :name ?n } UNION { ?n :absent ?t }"), 0);
    // The same for alternatives, each planned by itself.
    let either = |inner: &str| format!("{{ {inner} FILTER(?n = ?o) }} UNION {{ ?n :absent ?o }}");
    let grouped = |outer: &str, inner: &str| {
        check(&g, &format!("SELECT * {{ {outer} FILTER EXISTS {{ {} }} }}", either(inner))) > 0
    };
    assert!(grouped("?s :of ?o", "?t :name ?n"));
    assert!(!grouped(few, "?t :name ?n"));
    assert!(!grouped("?s :of ?o", join));
    assert!(grouped("{ SELECT ?o ?s { ?s :name ?o } LIMIT 7 }", "?s :name ?n"));
    // Then an order still finds the pairs of many solutions.
    let mut more = String::new();
    for i in 0..3000 {
        more += &format!("<http://ex/v{i}> <http://ex/of> \"n{i}\" .\n");
    }
    let g = Graph::load_str(&(ttl + &more), "turtle").unwrap();
    let q = format!("SELECT * {{ ?s :of ?o FILTER EXISTS {{ {join} FILTER(?n = ?o) }} }}");
    BATCHED.set(0);
    assert_eq!(rows(&g, &q).len(), 200 + 30);
    assert_eq!(BATCHED.get(), 1);
}

/// The deadline is also seen while a group is sorted, and in the search.
#[test]
fn a_sorted_group_stops_at_the_limits() {
    let g = numbers(3000);
    for body in [
        "?s :b ?o FILTER NOT EXISTS { ?t :a ?v FILTER(?v > ?o) }",
        "?s :from ?o ; :to ?p FILTER NOT EXISTS { ?t :from ?v ; :to ?w FILTER(?t != ?s && ?v < ?p && ?w > ?o) }",
    ] {
        let q = format!("PREFIX : <http://ex/> SELECT * {{ {body} }}");
        POLLED.set(0);
        crate::query(&g, &q).unwrap();
        let polls = POLLED.get();
        assert!(polls > 9 * 3000, "{polls}");
        for at in (1..polls).step_by(polls / 7) {
            let flag = std::sync::Arc::new(AtomicBool::new(false));
            CANCEL_AT.set(Some((at, flag.clone())));
            POLLED.set(0);
            let prepared = crate::PreparedQuery::parse(&q).unwrap();
            let budget = crate::QueryBudget::cancelled_by(flag);
            let result = crate::query_prepared_with_budget_detailed(&g, &prepared, &budget);
            CANCEL_AT.set(None);
            assert_eq!(result.unwrap_err(), crate::QueryFailure::Budget(crate::BudgetExceeded::Cancelled));
            assert!(POLLED.get() < at + 1100, "{} {at} {body}", POLLED.get());
        }
    }
}

#[cfg(feature = "parallel")]
#[test]
fn many_solutions_share_the_order_of_a_group() {
    let n = PAR_THRESHOLD + 1500;
    let mut ttl = String::from("@prefix : <http://ex/> .\n");
    for i in 0..n {
        ttl += &format!(":s{i} :a {} ; :b {}.0 .\n", i * 7919 % n, 2 * i);
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    for (test, answers) in [("?v > ?o", n.div_ceil(2)), ("?v >= ?o", n.div_ceil(2)), ("?v = ?o", n.div_ceil(2))] {
        let q = format!("SELECT * {{ ?s :b ?o FILTER EXISTS {{ ?t :a ?v FILTER({test}) }} }}");
        assert_eq!(rows(&g, &q).len(), answers, "{test}");
    }
}

#[test]
fn a_tree_finds_a_place_within_a_range() {
    let mut random = Random::new(7);
    for size in (1..40).chain([1000]) {
        for _ in 0..40 {
            let mut ranks: Vec<u32> = (0..size as u32).collect();
            for i in (1..size).rev() {
                ranks.swap(i, random.below(i + 1));
            }
            let tree = Tree::new(&ranks);
            let (a, b) = (random.below(size + 1), random.below(size + 1));
            let range = a.min(b)..a.max(b);
            let limit = random.below(size + 1) as u32;
            // How many of the best places a condition of its own turns away.
            let skipped = random.below(4) as u32;
            let mut seen = Vec::new();
            let mut looked = 0;
            let found = tree
                .find(
                    &range,
                    &mut |i| {
                        looked += 1;
                        Ok(ranks[i] < limit)
                    },
                    &mut |i| {
                        seen.push(i);
                        Ok(ranks[i] >= skipped)
                    },
                )
                .unwrap();
            assert_eq!(found, range.clone().any(|i| (skipped..limit).contains(&ranks[i])));
            assert!(seen.iter().all(|i| range.contains(i) && ranks[*i] < limit), "{range:?} {seen:?}");
            // Each place that fails leaves at most two parts for each level.
            let levels = size.next_power_of_two().ilog2() as usize + 1;
            assert!(looked <= 2 * levels * (1 + skipped as usize), "{looked} of {size}");
        }
    }
}
