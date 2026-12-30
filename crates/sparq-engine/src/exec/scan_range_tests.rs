//! Several bounds of one variable, and short lists of numbers, in one scan.

use super::*;

const PREFIX: &str = "PREFIX : <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

fn comparisons() -> Vec<NumCmp> {
    let ends = [
        f64::NEG_INFINITY,
        -1.5,
        0.0,
        0.5,
        1.0,
        3.0,
        1e300,
        f64::INFINITY,
        f64::NAN,
    ];
    let of = |t| {
        [
            NumCmp::Gt(t),
            NumCmp::Ge(t),
            NumCmp::Lt(t),
            NumCmp::Le(t),
            NumCmp::Eq(t),
        ]
    };
    ends.into_iter().flat_map(of).collect()
}

fn numbers() -> impl Iterator<Item = f64> {
    let around = |t: f64| [t.next_down(), t, t.next_up()];
    let special = [
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NAN,
        -2.0,
        0.25,
        2.0,
        4.0,
    ];
    [-1.5, 0.0, 0.5, 1.0, 3.0, 1e300]
        .into_iter()
        .flat_map(around)
        .chain(special)
}

#[test]
fn two_bounds_pass_what_both_pass() {
    let is_bound = |c: &NumCmp| !matches!(c, NumCmp::Eq(_));
    for a in comparisons() {
        for b in comparisons() {
            let nan = |c: NumCmp| c.render().contains("NaN");
            let Some(both) = a.and(b) else {
                assert!(
                    !is_bound(&a) || !is_bound(&b) || nan(a) || nan(b),
                    "{a:?} {b:?}"
                );
                continue;
            };
            for x in numbers() {
                assert_eq!(both.test(x), a.test(x) && b.test(x), "{x} {a:?} {b:?}");
            }
            for c in [NumCmp::Gt(0.5), NumCmp::Le(1.0)] {
                let three = both.and(c).unwrap();
                for x in numbers() {
                    assert_eq!(
                        three.test(x),
                        both.test(x) && c.test(x),
                        "{x} {both:?} {c:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_list_has_its_numbers() {
    let list = [5.0, -3.0, 0.5, 2.0, 7.0, 1e300, 4.0, 6.0];
    for x in numbers().into_iter().chain(list) {
        assert_eq!(NumCmp::OneOf(list).test(x), list.contains(&x), "{x}");
    }
}

#[test]
fn integers_in_the_range_are_those_that_pass() {
    let singles = comparisons();
    let pairs = singles
        .iter()
        .flat_map(|a| singles.iter().filter_map(|b| a.and(*b)));
    let lists = [
        [1.0; 8],
        [-3.0, 0.5, 1.0, 1.0, 1.0, 3.0, 3.5, 1e300],
        [0.5; 8],
        [f64::NAN; 8],
    ];
    let lists = lists.into_iter().map(NumCmp::OneOf);
    for cmp in singles.iter().copied().chain(pairs).chain(lists) {
        let scan = ScanCmp::Num(cmp);
        let range = inline_pass_values(scan);
        for v in (0..6).chain([dict::INLINE_BASE - 1]) {
            let inside = range.is_some_and(|(lo, hi)| (lo..=hi).contains(&v));
            let passes = cmp.test(v.into());
            assert!(inside || !passes, "{v} {cmp:?}");
            assert!(inside == passes || !scan.is_range(), "{v} {cmp:?}");
        }
        if let (false, Some((lo, hi))) = (scan.is_range(), range) {
            assert!(cmp.test(lo.into()) && cmp.test(hi.into()), "{cmp:?}");
        }
    }
}

/// The comparisons that the plan of a query makes in its scans, and what stays
/// a filter.
fn plan(g: &Graph, body: &str) -> Vec<String> {
    let text = crate::explain(g, &format!("{PREFIX}SELECT * WHERE {{ {body} }}")).unwrap();
    let mut found = Vec::new();
    for line in text.lines() {
        if let Some((_, rest)) = line.split_once("filter ?") {
            found.push(rest.split(" pushed").next().unwrap().to_owned());
        }
        if line.contains("Filter ") {
            found.push("rest".to_owned());
        }
    }
    found
}

#[test]
fn scans_test_ranges_and_short_lists() {
    let g = Graph::load_str(
        &format!("{PREFIX}:a :p 1 ; :q 2 , 1.5 ; :r \"x\" ."),
        "turtle",
    )
    .unwrap();
    let date = |day| format!("\"2020-01-0{day}\"^^xsd:date");
    for (filter, expected) in [
        ("?x > 1 && ?x <= 3", vec!["x > 1 and <= 3"]),
        ("3 > ?x && 1 <= ?x", vec!["x >= 1 and < 3"]),
        (
            "?x > 1 && ?x > 2 && ?x < 9 && ?x < 8",
            vec!["x > 2 and < 8"],
        ),
        ("?x IN (3, 1, 2.0, 1)", vec!["x in (3, 1, 2, 1)"]),
        (
            "?x = 1 || 2 = ?x || ?x IN (3, 4)",
            vec!["x in (3, 4, 2, 1)"],
        ),
        (
            "?x IN (1, 2, 3, 4, 5, 6, 7, 8)",
            vec!["x in (1, 2, 3, 4, 5, 6, 7, 8)"],
        ),
        // Each scan makes the comparisons of its own variable.
        (
            "?x > 1 && ?y < 3 && ?x < 9 && ?y > 0",
            vec!["x > 1 and < 9", "y > 0 and < 3"],
        ),
        ("?x > 1 && ?x < ?y", vec!["x > 1", "rest"]),
        // Other shapes stay a filter.
        ("?x IN (1, 2, 3, 4, 5, 6, 7, 8, 9)", vec!["rest"]),
        ("?x = 1 || ?y = 1", vec!["rest"]),
        ("?x = 1 || ?x > 3", vec!["rest"]),
        ("?x IN (1, \"a\")", vec!["rest"]),
        ("?x IN (1, ?y)", vec!["rest"]),
        ("?x IN (1, \"0.1\"^^xsd:float)", vec!["rest"]),
        ("?x IN ()", vec!["rest"]),
        ("?x NOT IN (1, 2)", vec!["rest"]),
    ] {
        let found = plan(&g, &format!(":a :p ?x ; :q ?y FILTER({filter})"));
        let mut found: Vec<&str> = found.iter().map(String::as_str).collect();
        found.sort_by_key(|f| (*f == "rest", *f));
        assert_eq!(found, expected, "{filter}");
    }
    // One scan is enough for a comparison.
    assert_eq!(plan(&g, ":a :p ?x . ?y :q ?x FILTER(?x > 1)"), ["x > 1"]);
    let found = plan(
        &g,
        &format!(":a :p ?x FILTER(?x > {} && ?x < {})", date(1), date(3)),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("x > exact temporal") && found[0].contains(" and < "),
        "{found:?}"
    );
}

/// A scan reads cached numbers, which would hide a number that is too large.
#[test]
fn checked_numbers_stay_with_the_filter() {
    let data = format!("{PREFIX}:a :p 1 , 9223372036854775808 .");
    let g = Graph::load_str(&data, "turtle").unwrap();
    let budget = crate::QueryBudget {
        strict_numeric_capacity: true,
        ..Default::default()
    };
    // The comparison with a double needs the value of the large integer.
    for filter in ["?x IN (1e0, 2)", "?x = 1e0 || ?x = 2", "?x > 0e0 && ?x < 3"] {
        let q = format!("{PREFIX}SELECT * WHERE {{ ?s :p ?x FILTER({filter}) }}");
        assert_eq!(crate::query(&g, &q).unwrap().rows.len(), 1, "{filter}");
        let checked = crate::query_with_budget(&g, &q, &budget);
        assert!(checked.unwrap_err().contains("numeric"), "{filter}");
    }
}

/// A filtered scan gives the rows of the whole scan that pass, in the same order,
/// however it reads them. A few rows are read alone.
#[test]
fn filtered_scans_keep_the_order() {
    use sparq_core::store::Scan;

    let data = |values: &[&str]| {
        let line = |i| {
            format!(
                ":s{} :p {} ; :q {} . ",
                i * 7 % 60,
                values[i % values.len()],
                i % 90
            )
        };
        let lines: String = (0..200).map(line).collect();
        Graph::load_str(&format!("{PREFIX}{lines}"), "turtle").unwrap()
    };
    let whole = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    let (mut few, mut many, mut mixed) = (0, 0, 0);
    for (values, inline) in [(&whole[..], true), (VALUES[1], false)] {
        for g in [data(values), data(values).into_compressed()] {
            let store = g.store();
            let id = |iri| g.id_of(&Term::NamedNode(oxrdf::NamedNode::new_unchecked(iri)));
            for s in [None, id("http://ex/s7")] {
                for p in [None, id("http://ex/p")] {
                    let pattern = [s, p, None];
                    for cmp in comparisons()
                        .into_iter()
                        .chain([NumCmp::OneOf([1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 4.0, 4.0])])
                    {
                        let filter = (2, ScanCmp::Num(cmp));
                        let passing = |scan: &Scan| {
                            let rows = scan.rows.iter().map(|row| scan.to_spo(row));
                            rows.filter(|spo| filter.1.test_id(&g, spo[2]))
                                .collect::<Vec<_>>()
                        };
                        for col in [None, Some(0), Some(1), Some(2)] {
                            let all = col.map_or_else(
                                || store.scan(&pattern),
                                |col| store.scan_sorted(&pattern, col),
                            );
                            let scan = filtered_scan(store, &pattern, col, Some(filter));
                            assert_eq!(scan.perm, all.perm, "{pattern:?} {col:?} {cmp:?}");
                            assert_eq!(
                                passing(&scan),
                                passing(&all),
                                "{pattern:?} {col:?} {cmp:?}"
                            );

                            let in_order = all.perm.order()[pattern.iter().flatten().count()] == 2;
                            let read = passing_rows(store, &pattern, filter);
                            let expected = match read {
                                Some(rows) if in_order || rows * 2 <= all.rows.len() => {
                                    few += 1;
                                    rows
                                }
                                Some(_) => {
                                    many += 1;
                                    all.rows.len()
                                }
                                None => {
                                    assert!(!inline);
                                    mixed += 1;
                                    all.rows.len()
                                }
                            };
                            assert_eq!(scan.rows.len(), expected, "{pattern:?} {col:?} {cmp:?}");
                            let join = filtered_sort(store, &pattern, Some(filter), Some(0));
                            assert_eq!(join, Some(if read.is_some() { 0 } else { 2 }));
                            assert_eq!(filtered_sort(store, &pattern, Some(filter), None), Some(2));
                            assert_eq!(filtered_sort(store, &pattern, None, col), col);
                        }
                    }
                }
            }
        }
    }
    assert!(
        few > 100 && many > 100 && mixed > 100,
        "{few} {many} {mixed}"
    );
}

/// Values of every kind: each line can be one graph.
const VALUES: [&[&str]; 5] = [
    &["0", "1", "2", "3", "4", "5", "6"],
    &[
        "0",
        "1",
        "2.0",
        "3",
        "-1",
        "2.5",
        "007",
        "\"4\"",
        ":n",
        "1e0",
        "-0.0",
        "\"NaN\"^^xsd:double",
        "\"INF\"^^xsd:double",
    ],
    &[
        "0",
        "1",
        "\"0.1\"^^xsd:float",
        "0.1",
        "3",
        "\"3\"^^xsd:float",
        "\"2.5\"^^xsd:float",
        "16777217",
    ],
    &[
        "1",
        "2",
        "2.00000000000000000001",
        "2.0",
        "9007199254740993",
        "3",
    ],
    &[
        "\"2020-01-01\"^^xsd:date",
        "\"2020-01-02\"^^xsd:date",
        "\"2020-01-02Z\"^^xsd:date",
        "\"2020-01-02T00:00:00Z\"^^xsd:dateTime",
        "\"2020-01-02T00:00:00\"^^xsd:dateTime",
        "\"2020-01-02T12:30:00.5Z\"^^xsd:dateTime",
        "\"2020-01-03\"^^xsd:date",
        "2",
    ],
];
const NUMBERS: &[&str] = &[
    "0",
    "1",
    "2",
    "2.5",
    "3",
    "0.1",
    "-1",
    "1e0",
    "\"INF\"^^xsd:double",
    "\"2.5\"^^xsd:float",
    "9007199254740993",
];

fn condition(random: &mut Random, values: &[&str], dates: bool) -> String {
    let constant = |random: &mut Random| match random.below(4) {
        0 => random.pick(values).to_owned(),
        _ if dates => random.pick(values).to_owned(),
        _ => random.pick(NUMBERS).to_owned(),
    };
    let var = random.pick(&["?x", "?x", "?y"]);
    match random.below(8) {
        0..5 => {
            let op = random.pick(&["<", "<=", ">", ">=", "<", ">", "="]);
            let c = constant(random);
            match random.below(3) {
                0 => format!("{c} {op} {var}"),
                _ => format!("{var} {op} {c}"),
            }
        }
        5 => {
            let list: Vec<String> = (0..1 + random.below(9)).map(|_| constant(random)).collect();
            format!("{var} IN ({})", list.join(", "))
        }
        6 => {
            let list: Vec<String> = (0..2 + random.below(3))
                .map(|_| format!("{var} = {}", constant(random)))
                .collect();
            format!("({})", list.join(" || "))
        }
        _ => random
            .pick(&["?x != 1", "BOUND(?x)", "?x < ?y", "isNumeric(?y)"])
            .to_owned(),
    }
}

/// Each query gives the same rows when its filters can only run after the scan.
#[test]
fn random_ranges_match_filters_after_the_scan() {
    let number = |name: &str, default| std::env::var(name).map_or(default, |v| v.parse().unwrap());
    let seed = number("RANGES_SEED", 1);
    let mut in_a_scan = 0;
    for round in 0..number("RANGES", 300) {
        let mut random = Random::new(seed + round);
        let kind = random.below(VALUES.len());
        let values = VALUES[kind];
        let mut data = PREFIX.to_owned();
        for i in 0..random.below(60) {
            let (p, o) = (random.pick(&[":p", ":p", ":q"]), random.pick(values));
            data.push_str(&format!(":s{} {p} {o} . ", i % 20));
        }
        let mut g = Graph::load_str(&data, "turtle").unwrap();
        if random.below(3) == 0 {
            g = g.into_compressed();
        }
        for _ in 0..10 {
            let body = random.pick(&[
                "?s :p ?x",
                "?s :p ?x , ?y",
                "?s :p ?x ; :q ?y",
                "?s ?p ?x . ?t :q ?y",
                "?x :p ?y . ?s :q ?x",
                "?y :p ?x",
            ]);
            let conditions: Vec<String> = (0..1 + random.below(4))
                .map(|_| condition(&mut random, values, kind == 4))
                .collect();
            let filter = conditions.join(random.pick(&[" && ", ") FILTER("]));
            let after = conditions.join(" && ");
            let rows = |filter: &str| {
                let q = format!("{PREFIX}SELECT * WHERE {{ {body} FILTER({filter}) }}");
                let mut rows: Vec<String> = crate::query(&g, &q)
                    .unwrap()
                    .rows
                    .iter()
                    .map(|row| format!("{row:?}"))
                    .collect();
                assert_eq!(crate::count(&g, &q).unwrap(), rows.len(), "{q}");
                rows.sort();
                rows
            };
            // No scan can test a condition of this form.
            let expected = rows(&format!("IF({after}, true, false)"));
            assert_eq!(rows(&filter), expected, "{body} FILTER({filter}) of {data}");
            in_a_scan += plan(&g, &format!("{body} FILTER({filter})"))
                .iter()
                .filter(|p| *p != "rest")
                .count();
        }
    }
    assert!(in_a_scan > 500, "{in_a_scan}");
}

/// A small random number generator for repeatable test data.
struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 16) % n as u64) as usize
    }
    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }
}
