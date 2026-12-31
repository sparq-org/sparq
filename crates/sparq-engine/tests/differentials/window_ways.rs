//! Random queries with windows. The answers must be those of the same query over a table that
//! holds the windows as a column, which `apply_window` adds.
#![cfg(feature = "window-functions")]

use oxrdf::{Term, Variable};
use sparq_core::Graph;
use sparq_engine::window::{
    apply_window, FrameBound, FrameUnit, SortKey, WindowAggregate, WindowFrame, WindowFunction,
    WindowSpec,
};
use sparq_engine::{query, query_over};

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % n
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

const PREFIX: &str = "PREFIX : <http://ex/> ";

fn data(random: &mut Random) -> Graph {
    let mut text = String::from("@prefix : <http://ex/> .\n");
    for i in 0..random.below(12) {
        text += &format!(":n{i} :i {i} .\n");
        for (property, values) in [
            ("d", ["1", "2", "\"x\""]),
            ("k", ["1", "2.0", "\"x\""]),
            ("v", ["1", "3", "7"]),
        ] {
            if random.below(5) > 0 {
                text += &format!(":n{i} :{property} {} .\n", random.pick(&values));
            }
        }
    }
    Graph::load_str(&text, "turtle").unwrap()
}

fn variable(name: &str) -> Variable {
    Variable::new(name).unwrap()
}

/// A window in the text and as the specification of `apply_window`, with the column `?w`.
fn window(random: &mut Random) -> (String, WindowSpec) {
    let mut text = String::new();
    let partition: Vec<&str> = ["d", "k"]
        .into_iter()
        .filter(|_| random.below(3) == 0)
        .collect();
    if !partition.is_empty() {
        text += &format!("PARTITION BY ?{} ", partition.join(" ?"));
    }
    // Rows that tie come in any order, so only what counts them alike may see ties.
    let ties = random.below(2) == 0;
    let mut keys: Vec<(&str, bool)> = Vec::new();
    keys.extend((random.below(3) > 0).then(|| ("k", random.below(2) == 0)));
    keys.extend((!ties).then(|| ("i", random.below(2) == 0)));
    if !keys.is_empty() {
        let keys: Vec<_> = keys
            .iter()
            .map(|(key, descending)| {
                if *descending {
                    format!("DESC(?{key})")
                } else {
                    format!("?{key}")
                }
            })
            .collect();
        text += &format!("ORDER BY {}", keys.join(random.pick(&[" ", ", "])));
    }
    let mut frame = WindowFrame {
        unit: FrameUnit::Range,
        start: FrameBound::UnboundedPreceding,
        end: FrameBound::CurrentRow,
    };
    let of = || variable("v");
    let (call, function) = match random.below(if ties { 7 } else { 11 }) {
        0 => ("RANK()", WindowFunction::Rank),
        1 => ("DENSE_RANK()", WindowFunction::DenseRank),
        7 => ("ROW_NUMBER()", WindowFunction::RowNumber),
        8 => ("NTILE(3)", WindowFunction::Ntile { buckets: 3 }),
        9 => (
            "LAG(?v, 2)",
            WindowFunction::Lag {
                of: of(),
                offset: 2,
                default: None,
            },
        ),
        10 => (
            "LEAD(?v)",
            WindowFunction::Lead {
                of: of(),
                offset: 1,
                default: None,
            },
        ),
        n => {
            if !keys.is_empty() && random.below(3) > 0 {
                let unit = if ties {
                    "RANGE"
                } else {
                    random.pick(&["ROWS", "RANGE"])
                };
                let far = if unit == "ROWS" { 5 } else { 2 };
                let bounds = [
                    (
                        "CURRENT ROW",
                        FrameBound::CurrentRow,
                        FrameBound::CurrentRow,
                    ),
                    (
                        "UNBOUNDED",
                        FrameBound::UnboundedPreceding,
                        FrameBound::UnboundedFollowing,
                    ),
                    (
                        "1 PRECEDING",
                        FrameBound::Preceding(1),
                        FrameBound::Preceding(1),
                    ),
                    (
                        "2 FOLLOWING",
                        FrameBound::Following(2),
                        FrameBound::Following(2),
                    ),
                    (
                        "3 PRECEDING",
                        FrameBound::Preceding(3),
                        FrameBound::Preceding(3),
                    ),
                ];
                let (start, end) = (bounds[random.below(far)], bounds[random.below(far)]);
                let side = |text: &str, side: &str| {
                    if text == "UNBOUNDED" {
                        format!("UNBOUNDED {side}")
                    } else {
                        text.to_owned()
                    }
                };
                text += &format!(
                    " {unit} BETWEEN {} AND {}",
                    side(start.0, "PRECEDING"),
                    side(end.0, "FOLLOWING")
                );
                let unit = if unit == "ROWS" {
                    FrameUnit::Rows
                } else {
                    FrameUnit::Range
                };
                frame = WindowFrame {
                    unit,
                    start: start.1,
                    end: end.2,
                };
            }
            let (call, agg) = match n {
                2 => ("COUNT(?v)", WindowAggregate::Count),
                3 => ("SUM(?v)", WindowAggregate::Sum),
                4 => ("AVG(?v)", WindowAggregate::Avg),
                5 => ("MIN(?v)", WindowAggregate::Min),
                _ => ("MAX(?v)", WindowAggregate::Max),
            };
            (call, WindowFunction::Aggregate { agg, of: of() })
        }
    };
    let order_by = keys
        .iter()
        .map(|(key, descending)| SortKey {
            var: variable(key),
            descending: *descending,
        })
        .collect();
    let partition_by = partition.into_iter().map(variable).collect();
    let spec = WindowSpec {
        partition_by,
        order_by,
        function,
        frame: Some(frame),
        new_var: variable("w"),
    };
    (format!("{call} OVER ({text})"), spec)
}

#[test]
fn a_window_is_a_column_of_the_query() {
    for seed in 0..600 {
        let mut random = Random(seed);
        let graph = data(&mut random);
        let rows = random.pick(&[
            "?s :i ?i OPTIONAL { ?s :d ?d } OPTIONAL { ?s :k ?k } OPTIONAL { ?s :v ?v }",
            "?s :i ?i ; :d ?d OPTIONAL { ?s :k ?k ; :v ?v }",
            "?s :i ?i ; :k ?k ; :v ?v . FILTER(?i > 2) BIND(?i - ?i AS ?d)",
            "{ ?s :i ?i ; :d ?d } UNION { ?s :i ?i MINUS { ?s :d ?x } } OPTIONAL { ?s :k ?k ; :v ?v }",
        ]);
        let (call, spec) = window(&mut random);
        let outer = random.pick(&[
            "SELECT ?i (@ AS ?x) { # } ORDER BY ?i",
            "SELECT ?i (@ AS ?x) { # } ORDER BY DESC(?x) ?i LIMIT 3 OFFSET 1",
            "SELECT ?i { # } ORDER BY @ DESC(?i) LIMIT 4",
            "SELECT DISTINCT ?d (@ AS ?x) { # } ORDER BY ?d ?x",
            "SELECT ?i (COALESCE(@ * 2, ?d, 'none') AS ?x) (?x = 2 AS ?y) { # } ORDER BY ?y ?i",
            "SELECT ?i ?x { { SELECT ?i ?d (@ AS ?x) { # } } FILTER(?x > 1) } ORDER BY ?i",
            "SELECT ?i ?j ?x { ?t :i ?j { SELECT ?i (@ AS ?x) { # } } FILTER(?j = ?x) } ORDER BY ?i ?j",
            "SELECT ?t ?x { ?t :i ?i OPTIONAL { SELECT ?i (@ AS ?x) { # } LIMIT 100 } } ORDER BY ?i",
            "SELECT ?d (COUNT(?x) AS ?n) { { SELECT ?i ?d (@ AS ?x) { # } } } GROUP BY ?d ORDER BY ?d",
        ]);
        let text = |rows: &str, window: &str| {
            format!("{PREFIX}{}", outer.replace('@', window).replace('#', rows))
        };
        let plain = query(
            &graph,
            &format!("{PREFIX}SELECT ?s ?i ?d ?k ?v {{ {rows} }}"),
        )
        .unwrap();
        let table = apply_window(&plain, &spec).unwrap();
        let cell = |cell: &Option<Term>| {
            cell.as_ref()
                .map_or("UNDEF".to_owned(), |term| term.to_string())
        };
        let lines: Vec<_> = table
            .rows
            .iter()
            .map(|row| format!("({})", row.iter().map(cell).collect::<Vec<_>>().join(" ")))
            .collect();
        let values = format!("VALUES (?s ?i ?d ?k ?v ?w) {{ {} }}", lines.join(" "));

        let inline = text(rows, &call);
        let found =
            query_over(&graph, &inline).unwrap_or_else(|e| panic!("seed {seed}: {inline}: {e}"));
        let expected = query(&graph, &text(&values, "?w")).unwrap();
        assert_eq!(found.vars, expected.vars, "seed {seed}: {inline}");
        assert_eq!(found.rows, expected.rows, "seed {seed}: {inline}\n{values}");
    }
}
