//! Integration test for the inline `OVER(…)` window-clause SYNTAX (sq-h564),
//! exercised through the public `sparq_engine::query_over` entry point — a
//! NON-STANDARD, OPT-IN extension (the `window-functions` cargo feature). This is
//! the end-to-end "parse + eval an inline-OVER query" check the bead asks for:
//! a `ROW_NUMBER()` / `RANK()` over a known `PARTITION BY` / `ORDER BY` yields the
//! correct sequence.
#![cfg(feature = "window-functions")]

use oxrdf::Term;
use sparq_core::Graph;
use sparq_engine::{query_over, QueryResult};

const DATA: &str = r#"@prefix ex: <http://ex/> .
    ex:a ex:dept "eng"   ; ex:sales 30 .
    ex:b ex:dept "eng"   ; ex:sales 30 .
    ex:c ex:dept "eng"   ; ex:sales 20 .
    ex:d ex:dept "sales" ; ex:sales 10 .
    ex:e ex:dept "sales" ; ex:sales 40 ."#;

fn g() -> Graph {
    Graph::load_str(DATA, "turtle").unwrap()
}

fn int(cell: &Option<Term>) -> i64 {
    match cell {
        Some(Term::Literal(l)) => l.value().parse().expect("integer literal"),
        other => panic!("expected an integer literal, got {other:?}"),
    }
}

/// emp short name (`ex:a` → `a`).
fn name(cell: &Option<Term>) -> String {
    match cell {
        Some(Term::NamedNode(n)) => n.as_str().rsplit('/').next().unwrap().to_string(),
        other => panic!("expected an IRI, got {other:?}"),
    }
}

/// Find the value in `col` for the row whose `emp` (col 0) short name is `emp`.
fn for_emp(r: &QueryResult, emp: &str, col: usize) -> i64 {
    for row in &r.rows {
        if name(&row[0]) == emp {
            return int(&row[col]);
        }
    }
    panic!("emp {emp} not found in result");
}

#[test]
fn row_number_over_partition_by_order_by() {
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp \
            (ROW_NUMBER() OVER (PARTITION BY ?dept ORDER BY DESC(?sales)) AS ?rn) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }";
    let r = query_over(&g(), q).unwrap();
    assert_eq!(r.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>(), ["emp", "rn"]);
    // eng partition desc by sales: a=30,b=30 tie (broken stably by input order → a<b),
    // then c=20 → row numbers a=1, b=2, c=3.
    assert_eq!(for_emp(&r, "a", 1), 1);
    assert_eq!(for_emp(&r, "b", 1), 2);
    assert_eq!(for_emp(&r, "c", 1), 3);
    // sales partition desc: e=40, d=10 → e=1, d=2.
    assert_eq!(for_emp(&r, "e", 1), 1);
    assert_eq!(for_emp(&r, "d", 1), 2);
}

#[test]
fn rank_has_gaps_after_ties() {
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp \
            (RANK() OVER (PARTITION BY ?dept ORDER BY DESC(?sales)) AS ?r) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }";
    let r = query_over(&g(), q).unwrap();
    // eng: a=30,b=30 → rank 1; c=20 → rank 3 (GAP after the 2-way tie).
    assert_eq!(for_emp(&r, "a", 1), 1);
    assert_eq!(for_emp(&r, "b", 1), 1);
    assert_eq!(for_emp(&r, "c", 1), 3);
    // sales: e=40 → 1, d=10 → 2.
    assert_eq!(for_emp(&r, "e", 1), 1);
    assert_eq!(for_emp(&r, "d", 1), 2);
}

#[test]
fn a_window_has_the_order_of_order_by() {
    let rows = r#"WHERE { VALUES (?emp ?key) {
        (ex:two_string "2"^^xsd:string) (ex:ten_number 10) (ex:two_lang "2"@en) (ex:unbound UNDEF)
        (ex:two_number 2) (ex:ten_string "10"^^xsd:string) (ex:invalid_integer "1.5"^^xsd:integer)
        (ex:date "2024-05-06"^^xsd:date) (ex:yes true) (ex:iri ex:x) (ex:custom "0"^^ex:datatype)
    } }"#;
    let prefixes = "PREFIX ex: <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>";
    for key in ["?key", "DESC(?key)"] {
        let window = query_over(
            &Graph::new(),
            &format!("{prefixes} SELECT ?emp (ROW_NUMBER() OVER (ORDER BY {key}) AS ?r) {rows}"),
        )
        .unwrap();
        let plain = query_over(
            &Graph::new(),
            &format!("{prefixes} SELECT ?emp {rows} ORDER BY {key}"),
        )
        .unwrap();
        for (i, row) in plain.rows.iter().enumerate() {
            assert_eq!(
                for_emp(&window, &name(&row[0]), 1),
                i as i64 + 1,
                "{}",
                name(&row[0])
            );
        }
    }
}

#[test]
fn numeric_order_keys_define_rank_and_range_peers() {
    let q = r#"PREFIX ex: <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        SELECT ?emp (RANK() OVER (ORDER BY ?key) AS ?r)
            (COUNT(?key) OVER (ORDER BY ?key RANGE BETWEEN CURRENT ROW AND CURRENT ROW) AS ?peers)
        WHERE { VALUES (?emp ?key) {
            (ex:higher "+9007199254740993"^^xsd:integer)
            (ex:integer "9007199254740992"^^xsd:integer)
            (ex:double "9007199254740992E0"^^xsd:double)
            (ex:float "9007199254740994"^^xsd:float)
        } }"#;
    let r = query_over(&Graph::new(), q).unwrap();
    // The float's lexical rounds to the lower integer in the float value space.
    for (emp, rank, peers) in [
        ("higher", 4, 1),
        ("integer", 1, 3),
        ("double", 1, 3),
        ("float", 1, 3),
    ] {
        assert_eq!(for_emp(&r, emp, 1), rank, "{emp}");
        assert_eq!(for_emp(&r, emp, 2), peers, "{emp}");
    }
}

#[test]
fn trailing_keyword_order_direction() {
    // `ORDER BY ?sales DESC` (the SQL trailing-keyword spelling) parses the same
    // as `ORDER BY DESC(?sales)`.
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp \
            (DENSE_RANK() OVER (PARTITION BY ?dept ORDER BY ?sales DESC) AS ?dr) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }";
    let r = query_over(&g(), q).unwrap();
    // eng dense rank: 30→1, 30→1, 20→2 (no gap).
    assert_eq!(for_emp(&r, "a", 1), 1);
    assert_eq!(for_emp(&r, "c", 1), 2);
}

#[test]
fn order_by_computed_expression_in_over() {
    // sq-c1jv: an OVER ORDER BY key that is a computed SPARQL EXPRESSION rather
    // than a projected variable. `(?sales * -1)` ascending == `?sales` descending,
    // so ROW_NUMBER over it reproduces the descending-by-sales ranking. The helper
    // binding the expression must NOT leak into the output columns.
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp \
            (ROW_NUMBER() OVER (PARTITION BY ?dept ORDER BY (?sales * -1)) AS ?rn) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }";
    let r = query_over(&g(), q).unwrap();
    // Output is exactly the named columns — the expression helper is dropped.
    assert_eq!(r.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>(), ["emp", "rn"]);
    // eng partition, sales*-1 ascending == sales descending: a=30,b=30 tie (stable
    // by input order a<b), then c=20 → row numbers a=1, b=2, c=3.
    assert_eq!(for_emp(&r, "a", 1), 1);
    assert_eq!(for_emp(&r, "b", 1), 2);
    assert_eq!(for_emp(&r, "c", 1), 3);
    // sales partition, sales*-1 ascending == sales descending: e=40, d=10 → e=1, d=2.
    assert_eq!(for_emp(&r, "e", 1), 1);
    assert_eq!(for_emp(&r, "d", 1), 2);
}

#[test]
fn order_by_computed_expression_desc() {
    // The DESC()-wrapped expression form: `DESC(?sales + 0)` orders descending by
    // the computed key, so RANK gives the largest-sales row rank 1.
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp \
            (RANK() OVER (ORDER BY DESC(?sales + 0)) AS ?r) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }";
    let r = query_over(&g(), q).unwrap();
    assert_eq!(r.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>(), ["emp", "r"]);
    // Single partition, ?sales+0 descending: e=40→1, a=30,b=30→2 (tie), c=20→4, d=10→5.
    assert_eq!(for_emp(&r, "e", 1), 1);
    assert_eq!(for_emp(&r, "a", 1), 2);
    assert_eq!(for_emp(&r, "b", 1), 2);
    assert_eq!(for_emp(&r, "c", 1), 4);
    assert_eq!(for_emp(&r, "d", 1), 5);
}

#[test]
fn ordinary_query_passes_through_unchanged() {
    // No OVER clause → identical to sparq_engine::query.
    let q = "PREFIX ex: <http://ex/> SELECT ?emp WHERE { ?emp ex:dept ?d }";
    let viaq = query_over(&g(), q).unwrap();
    assert_eq!(viaq.rows.len(), 5);
    assert_eq!(viaq.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>(), ["emp"]);
}

// ---- inline windowed AGGREGATES + frames (sq-imj8) ----

#[test]
fn inline_windowed_sum_per_partition() {
    // SUM(?sales) OVER (PARTITION BY ?dept): each emp sees its dept's sales total.
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp \
            (SUM(?sales) OVER (PARTITION BY ?dept) AS ?dept_total) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }";
    let r = query_over(&g(), q).unwrap();
    assert_eq!(r.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>(), ["emp", "dept_total"]);
    // eng = 30+30+20 = 80; sales = 10+40 = 50.
    for emp in ["a", "b", "c"] {
        assert_eq!(for_emp(&r, emp, 1), 80);
    }
    for emp in ["d", "e"] {
        assert_eq!(for_emp(&r, emp, 1), 50);
    }
}

#[test]
fn inline_running_total_rows_frame() {
    // ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW — a running total of sales
    // over the whole result ordered ascending by sales (10,20,30,30,40).
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp ?sales \
            (SUM(?sales) OVER (ORDER BY ?sales ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS ?run) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }";
    let r = query_over(&g(), q).unwrap();
    assert_eq!(r.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>(), ["emp", "sales", "run"]);
    // d (sales=10) is first → run 10. e (sales=40) is last → run = grand total 130
    // (10+20+30+30+40).
    assert_eq!(for_emp(&r, "d", 2), 10);
    assert_eq!(for_emp(&r, "e", 2), 130);
    // c (sales=20) → 10+20 = 30.
    assert_eq!(for_emp(&r, "c", 2), 30);
}

#[test]
fn inline_moving_average_rows_n_preceding() {
    // AVG(?sales) OVER (ORDER BY ?sales ROWS 1 PRECEDING) — a 2-row trailing moving
    // average. ordered: d=10, c=20, a=30, b=30, e=40. The first row's frame is just
    // itself (avg = its own value).
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp ?sales \
            (AVG(?sales) OVER (ORDER BY ?sales ROWS 1 PRECEDING) AS ?mavg) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }";
    let r = query_over(&g(), q).unwrap();
    // d is the smallest (sales=10), its trailing 1-row frame is itself → avg 10. The
    // average of integers is a decimal, as for the plain AVG.
    for (emp, average) in [("d", "10.0"), ("c", "15.0"), ("e", "35.0")] {
        let row = r.rows.iter().find(|row| name(&row[0]) == emp).unwrap();
        let expected = format!("\"{average}\"^^<http://www.w3.org/2001/XMLSchema#decimal>");
        assert_eq!(row[2].as_ref().unwrap().to_string(), expected, "{emp}");
    }
}

#[test]
fn inline_range_frame_includes_peer_group() {
    // RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW — the two sales=30 rows are
    // PEERS, so both see the same running total (10+20+30+30 = 90), unlike ROWS.
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp ?sales \
            (SUM(?sales) OVER (ORDER BY ?sales RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS ?run) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }";
    let r = query_over(&g(), q).unwrap();
    // a and b both have sales=30 → both run = 90 (their shared peer group included:
    // 10+20+30+30).
    assert_eq!(for_emp(&r, "a", 2), 90);
    assert_eq!(for_emp(&r, "b", 2), 90);
    // d=10 → 10; c=20 → 30; e=40 → 130 (the grand total 10+20+30+30+40).
    assert_eq!(for_emp(&r, "d", 2), 10);
    assert_eq!(for_emp(&r, "c", 2), 30);
    assert_eq!(for_emp(&r, "e", 2), 130);
}

#[test]
fn inline_frame_on_ranking_function_is_rejected() {
    // A frame is only valid on a windowed aggregate; on a ranking function it errors.
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp (RANK() OVER (ORDER BY ?sales ROWS UNBOUNDED PRECEDING) AS ?r) \
        WHERE { ?emp ex:sales ?sales }";
    assert!(query_over(&g(), q).is_err());
}

// ---- offset / positional functions inline (LAG / LEAD / NTILE) — sq-hqhc ----

/// Find the value in `col` for the row whose `emp` is `emp`, allowing an unbound cell.
fn opt_for_emp(r: &QueryResult, emp: &str, col: usize) -> Option<i64> {
    for row in &r.rows {
        if name(&row[0]) == emp {
            return row[col].as_ref().map(|t| match t {
                Term::Literal(l) => l.value().parse().expect("integer literal"),
                other => panic!("expected integer, got {other:?}"),
            });
        }
    }
    panic!("emp {emp} not found");
}

#[test]
fn inline_lag_previous_sales() {
    // LAG(?sales) OVER (ORDER BY ?sales): each row sees the previous-by-sales value.
    // ordered: d=10, c=20, a=30, b=30, e=40.
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp ?sales (LAG(?sales) OVER (ORDER BY ?sales) AS ?prev) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }";
    let r = query_over(&g(), q).unwrap();
    assert_eq!(r.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>(), ["emp", "sales", "prev"]);
    // d is the smallest → no predecessor (unbound). c sees d=10. e sees the previous
    // 30 (a or b — both are 30). The first-in-order row's lag is unbound.
    assert_eq!(opt_for_emp(&r, "d", 2), None);
    assert_eq!(opt_for_emp(&r, "c", 2), Some(10));
    assert_eq!(opt_for_emp(&r, "e", 2), Some(30));
}

#[test]
fn inline_lag_with_offset_and_default() {
    // LAG(?sales, 2, 0): two rows back, default 0 when out of partition.
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp ?sales (LAG(?sales, 2, 0) OVER (ORDER BY ?sales) AS ?prev2) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }";
    let r = query_over(&g(), q).unwrap();
    // ordered d=10, c=20, a=30, b=30, e=40. The first two (d,c) have no 2-back row → 0.
    assert_eq!(opt_for_emp(&r, "d", 2), Some(0));
    assert_eq!(opt_for_emp(&r, "c", 2), Some(0));
    // a (3rd) sees d=10; e (5th) sees a/b=30.
    assert_eq!(opt_for_emp(&r, "a", 2), Some(10));
    assert_eq!(opt_for_emp(&r, "e", 2), Some(30));
}

#[test]
fn inline_lead_next_sales() {
    // LEAD(?sales) OVER (ORDER BY ?sales): each row sees the next-by-sales value.
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp ?sales (LEAD(?sales) OVER (ORDER BY ?sales) AS ?next) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }";
    let r = query_over(&g(), q).unwrap();
    // ordered d=10, c=20, a=30, b=30, e=40. d sees c=20; e (last) → unbound.
    assert_eq!(opt_for_emp(&r, "d", 2), Some(20));
    assert_eq!(opt_for_emp(&r, "e", 2), None);
}

#[test]
fn inline_ntile_buckets() {
    // NTILE(2) over 5 rows (ordered d,c,a,b,e) → buckets sizes 3,2: [1,1,1,2,2].
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp ?sales (NTILE(2) OVER (ORDER BY ?sales) AS ?half) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }";
    let r = query_over(&g(), q).unwrap();
    // 5 % 2 = 1 → first bucket gets the extra row. ordered d,c,a → bucket 1; b,e → 2.
    assert_eq!(for_emp(&r, "d", 2), 1);
    assert_eq!(for_emp(&r, "c", 2), 1);
    assert_eq!(for_emp(&r, "a", 2), 1);
    assert_eq!(for_emp(&r, "b", 2), 2);
    assert_eq!(for_emp(&r, "e", 2), 2);
}

// ---- named WINDOW clause (sq-hqhc) ----

#[test]
fn named_window_clause_reused_across_items() {
    // A WINDOW w AS (…) clause defines one spec reused by two projection items:
    // RANK() and DENSE_RANK() both OVER w. The WINDOW clause is a sparq extension
    // recognised only on `query_over`; it is stripped before the engine runs.
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp \
            (RANK() OVER w AS ?r) \
            (DENSE_RANK() OVER w AS ?dr) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales } \
        WINDOW w AS (PARTITION BY ?dept ORDER BY DESC(?sales))";
    let r = query_over(&g(), q).unwrap();
    assert_eq!(r.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>(), ["emp", "r", "dr"]);
    // eng (30,30,20): RANK a=1,b=1,c=3 (gap); DENSE_RANK a=1,b=1,c=2 (no gap).
    assert_eq!(for_emp(&r, "a", 1), 1); // RANK
    assert_eq!(for_emp(&r, "c", 1), 3);
    assert_eq!(for_emp(&r, "a", 2), 1); // DENSE_RANK
    assert_eq!(for_emp(&r, "c", 2), 2);
    // sales partition (40,10): e=1, d=2 under both.
    assert_eq!(for_emp(&r, "e", 1), 1);
    assert_eq!(for_emp(&r, "d", 1), 2);
}

#[test]
fn named_window_with_limit_modifier_after() {
    // The WINDOW clause is correctly bounded by a trailing LIMIT modifier (it must
    // not swallow it), and `OVER w` still resolves.
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp (ROW_NUMBER() OVER w AS ?rn) \
        WHERE { ?emp ex:dept ?dept ; ex:sales ?sales } \
        WINDOW w AS (PARTITION BY ?dept ORDER BY ?sales) \
        LIMIT 100";
    let r = query_over(&g(), q).unwrap();
    assert_eq!(r.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>(), ["emp", "rn"]);
    assert_eq!(r.rows.len(), 5);
}

#[test]
fn over_undefined_window_name_is_error() {
    // `OVER w` with no matching WINDOW definition is a clear error.
    let q = "PREFIX ex: <http://ex/> \
        SELECT ?emp (RANK() OVER w AS ?r) \
        WHERE { ?emp ex:sales ?sales }";
    assert!(query_over(&g(), q).is_err());
}

// ---- windows as part of the query ----

/// The rows with spaces between the cells and `/` between the rows, `-` for unbound.
fn shown(graph: &Graph, body: &str) -> String {
    let result = query_over(graph, &format!("PREFIX ex: <http://ex/> {body}"))
        .unwrap_or_else(|e| panic!("{body}: {e}"));
    let cell = |cell: &Option<Term>| match cell {
        Some(Term::Literal(l)) => l.value().to_owned(),
        Some(Term::NamedNode(_)) => name(cell),
        Some(other) => other.to_string(),
        None => "-".to_owned(),
    };
    let row = |row: &Vec<Option<Term>>| row.iter().map(cell).collect::<Vec<_>>().join(" ");
    result.rows.iter().map(row).collect::<Vec<_>>().join(" / ")
}

const SALES: &str = "WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }";

#[test]
fn the_rest_of_the_query_sees_the_window() {
    let rank = "RANK() OVER (ORDER BY DESC(?sales))";
    for (query, expected) in [
        (format!("SELECT ?emp ({rank} AS ?r) {SALES} ORDER BY DESC(?r) ?emp"), "d 5 / c 4 / a 2 / b 2 / e 1"),
        (format!("SELECT ?emp ({rank} AS ?r) {SALES} ORDER BY ?r ?emp LIMIT 2 OFFSET 1"), "a 2 / b 2"),
        // Not only in SELECT.
        (format!("SELECT ?emp {SALES} ORDER BY {rank} ?emp LIMIT 2"), "e / a"),
        (format!("SELECT (COUNT(*) OVER () AS ?n) {SALES} LIMIT 1"), "5"),
        (format!("SELECT DISTINCT ?dept (SUM(?sales) OVER (PARTITION BY ?dept) AS ?s) {SALES} ORDER BY ?s"), "sales 50 / eng 80"),
        (format!("SELECT ?emp (100 - 10 * {rank} AS ?x) (?x / 2 AS ?half) {SALES} ORDER BY ?x LIMIT 1"), "d 50 25.0"),
        (format!("SELECT ?emp (IF({rank} <= 2, 'top', 'rest') AS ?x) {SALES} ORDER BY ?emp"), "a top / b top / c rest / d rest / e top"),
        // A window over the answers of another one.
        (format!("SELECT ?emp ({rank} AS ?r) (COUNT(*) OVER (PARTITION BY ?r) AS ?n) {SALES} ORDER BY ?r ?emp"), "e 1 1 / a 2 2 / b 2 2 / c 4 1 / d 5 1"),
        (format!("SELECT * (ROW_NUMBER() OVER (ORDER BY ?sales) AS ?r) {SALES} ORDER BY ?r LIMIT 1"), "sales d 10 1"),
    ] {
        assert_eq!(shown(&g(), &query), expected, "{query}");
    }
}

#[test]
fn a_window_sees_the_groups_of_its_query() {
    for (query, expected) in [
        ("SELECT ?dept (SUM(?sales) AS ?s) (RANK() OVER (ORDER BY DESC(?s)) AS ?r) WHERE { ?emp ex:dept ?dept ; ex:sales ?sales } GROUP BY ?dept ORDER BY ?r", "eng 80 1 / sales 50 2"),
        ("SELECT ?dept (RANK() OVER (ORDER BY SUM(?sales)) AS ?r) WHERE { ?emp ex:dept ?dept ; ex:sales ?sales } GROUP BY ?dept ORDER BY ?r", "sales 1 / eng 2"),
        ("SELECT ?dept (COUNT(*) OVER () AS ?n) WHERE { ?emp ex:dept ?dept ; ex:sales ?sales } GROUP BY ?dept HAVING (SUM(?sales) > 60)", "eng 1"),
    ] {
        assert_eq!(shown(&g(), query), expected, "{query}");
    }
}

#[test]
fn a_subquery_can_have_windows() {
    let best = "SELECT ?dept ?emp (ROW_NUMBER() OVER w AS ?n) WHERE { ?emp ex:dept ?dept ; ex:sales ?sales } WINDOW w AS (PARTITION BY ?dept ORDER BY DESC(?sales) ?emp)";
    for (query, expected) in [
        // The first of each department.
        (format!("SELECT ?dept ?emp {{ {{ {best} }} FILTER(?n = 1) }} ORDER BY ?dept"), "eng a / sales e"),
        // The same name means something else out here.
        (format!("SELECT ?emp (RANK() OVER w AS ?r) {{ {{ {best} }} FILTER(?n = 1) }} WINDOW w AS (ORDER BY ?emp) ORDER BY ?r"), "a 1 / e 2"),
        (format!("SELECT ?e ?n {{ VALUES ?e {{ ex:c ex:x }} OPTIONAL {{ {{ {best} }} FILTER(?emp = ?e) }} }} ORDER BY ?e"), "c 3 / x -"),
        (format!("SELECT ?emp {{ ?emp ex:sales ?s MINUS {{ {{ {best} }} FILTER(?n > 1) }} }} ORDER BY ?emp"), "a / e"),
    ] {
        assert_eq!(shown(&g(), &query), expected, "{query}");
    }
}

#[test]
fn a_window_stays_in_its_graph() {
    let data = "@prefix ex: <http://ex/> . ex:g { ex:a ex:v 1 . ex:b ex:v 2 } ex:h { ex:c ex:v 3 } ex:d ex:v 4 .";
    let graph = Graph::load_dataset(data, "trig").unwrap();
    let count = "SELECT ?s (COUNT(*) OVER () AS ?n)";
    for (query, expected) in [
        (format!("{count} {{ ?s ex:v ?v }}"), "d 1"),
        (
            format!("{count} FROM ex:g {{ ?s ex:v ?v }} ORDER BY ?s"),
            "a 2 / b 2",
        ),
        (
            format!("{count} FROM NAMED ex:g {{ GRAPH ?g {{ ?s ex:v ?v }} }} ORDER BY ?s"),
            "a 2 / b 2",
        ),
        (
            format!("SELECT ?g ?s ?n {{ GRAPH ?g {{ {count} {{ ?s ex:v ?v }} }} }} ORDER BY ?s"),
            "g a 2 / g b 2 / h c 1",
        ),
    ] {
        assert_eq!(shown(&graph, &query), expected, "{query}");
    }
}

#[test]
fn an_aggregate_with_an_order_reads_up_to_its_row() {
    let run = |window: &str| {
        shown(
            &g(),
            &format!("SELECT ?emp (SUM(?sales) OVER ({window}) AS ?s) {SALES} ORDER BY ?emp"),
        )
    };
    let ties_included = "a 90 / b 90 / c 30 / d 10 / e 130";
    assert_eq!(run("ORDER BY ?sales"), ties_included);
    assert_eq!(
        run("ORDER BY ?sales RANGE UNBOUNDED PRECEDING"),
        ties_included
    );
    assert_eq!(
        run("ORDER BY ?sales ROWS UNBOUNDED PRECEDING"),
        "a 60 / b 90 / c 30 / d 10 / e 130"
    );
    assert_eq!(
        run("PARTITION BY ?dept ORDER BY ?sales, ?emp"),
        "a 50 / b 80 / c 20 / d 10 / e 50"
    );
    assert_eq!(
        run("ORDER BY ?sales ROWS BETWEEN 1 FOLLOWING AND 2 FOLLOWING"),
        "a 70 / b 40 / c 60 / d 50 / e 0"
    );
    assert_eq!(run(""), "a 130 / b 130 / c 130 / d 130 / e 130");
}

/// The same instant in two time zones ties, and MIN and MAX compare instants.
#[test]
fn times_are_ordered_by_value() {
    let rows = "WHERE { VALUES (?i ?t) { (1 '2024-01-01T12:00:00Z'^^xsd:dateTime) (2 '2024-01-01T13:00:00+01:00'^^xsd:dateTime) (3 '2024-01-01T12:30:00+01:00'^^xsd:dateTime) } }";
    let times = |select: &str| {
        shown(&g(), &format!("PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT {select} {rows} ORDER BY ?i"))
    };
    assert_eq!(
        times("?i (RANK() OVER (ORDER BY ?t) AS ?r)"),
        "1 2 / 2 2 / 3 1"
    );
    assert_eq!(
        times("(STR(MIN(?t) OVER ()) AS ?r)").split(" / ").next(),
        Some("2024-01-01T12:30:00+01:00")
    );
}

#[test]
fn every_spelling_of_a_window_is_read() {
    let rows = "{ VALUES (?i ?a ?b) { (1 1 9) (2 2 5) (3 2 7) } } ORDER BY ?i";
    let rank = "1 3 / 2 1 / 3 2";
    for window in [
        "ORDER BY DESC(?a) ?b",
        "ORDER BY DESC (?a) ASC(?b)",
        "order by ?a desc, ?b",
        "ORDER BY ?a DESC ?b ASC",
        "ORDER BY (0 - ?a), ?b",
        "ORDER BY 0 - ?a, ?b",
        "ORDER BY ?a * 100 - ?b DESC",
        "ORDER BY # DESC(?b)\n DESC(?a), # ?b,\n ?b",
        "ORDER BY IF(?a < 2, ')', \"\"\"(,\\\"\"\"\"), ?b",
        "ORDER BY STR(IRI(CONCAT('http://ex/', STR(9 - ?a)))) ?b",
        "PARTITION BY 1, (?a < 9) ORDER BY DESC(?a) ?b",
        "PARTITION BY STRLEN('x') ?missing ORDER BY DESC(?a) ?b",
    ] {
        let query = format!("SELECT ?i (rank() over ({window}) AS ?r) {rows}");
        assert_eq!(shown(&g(), &query), rank, "{query}");
    }
    for (call, expected) in [
        ("LAG(?b) OVER w", "- / 9 / 5"),
        ("LEAD(?a + ?b, 1, 'none') OVER w", "7 / 9 / none"),
        ("LAG(?b, 2, -1) OVER w", "-1 / -1 / 9"),
        ("LAG(?b, 0) OVER w", "9 / 5 / 7"),
        ("LAG(?b, 1, ?a) OVER w", "1 / 9 / 5"),
        ("LAG(?b, 1, ex:none) OVER w", "none / 9 / 5"),
        ("LAG(?b, 1, \"a\\\"b\"@en) OVER w", "a\"b / 9 / 5"),
        ("NTILE(2) OVER w", "1 / 1 / 2"),
        ("NTILE(9) OVER w", "1 / 2 / 3"),
        ("COUNT(*) OVER (ORDER BY ?i ROWS 1 PRECEDING)", "1 / 2 / 2"),
        ("COUNT(?missing) OVER ()", "0 / 0 / 0"),
        ("MAX(?a * ?b) OVER w", "9 / 10 / 14"),
        ("MIN(?missing) OVER w", "- / - / -"),
    ] {
        let query = format!(
            "SELECT ({call} AS ?r) {} WINDOW w AS (ORDER BY ?i) ORDER BY ?i",
            rows.replace(" ORDER BY ?i", "")
        );
        assert_eq!(shown(&g(), &query), expected, "{query}");
    }
    // OVER in a string, a comment or a name is no window.
    assert_eq!(
        shown(
            &g(),
            "SELECT ?over { VALUES ?over { 'RANK() OVER ()' } # RANK() OVER ()\n }"
        ),
        "RANK() OVER ()"
    );
}

#[test]
fn a_mistake_in_a_window_is_an_error() {
    let rows = "{ ?emp ex:dept ?dept ; ex:sales ?sales }";
    for (query, expected) in [
        (format!("SELECT (RANK(?emp) OVER () AS ?r) {rows}"), "RANK takes empty args"),
        (format!("SELECT (SUM(DISTINCT ?sales) OVER () AS ?r) {rows}"), "DISTINCT"),
        (format!("SELECT (MEDIAN(?sales) OVER () AS ?r) {rows}"), "MEDIAN is no window function"),
        (format!("SELECT (NTILE(0) OVER () AS ?r) {rows}"), "whole number"),
        (format!("SELECT (LAG(?emp, ?sales) OVER () AS ?r) {rows}"), "whole number"),
        (format!("SELECT (LAG(?emp, 1, 2, 3) OVER () AS ?r) {rows}"), "takes an expression"),
        (format!("SELECT (SUM() OVER () AS ?r) {rows}"), "one argument"),
        (format!("SELECT (RANK() OVER w AS ?r) {rows}"), "the window w is not defined"),
        (format!("SELECT (RANK() OVER (ORDER BY ?sales ROWS 1 PRECEDING) AS ?r) {rows}"), "only an aggregate has a frame"),
        (format!("SELECT (SUM(?sales) OVER (ROWS 1 PRECEDING) AS ?r) {rows}"), "needs ORDER BY"),
        (format!("SELECT (SUM(?sales) OVER (ORDER BY ?sales ROWS BETWEEN 1 AND 2) AS ?r) {rows}"), "is no frame"),
        (format!("SELECT (SUM(?sales) OVER (ORDER BY ?sales RANGE 1 PRECEDING) AS ?r) {rows}"), "RANGE"),
        (format!("SELECT (RANK() OVER (ORDER ?sales) AS ?r) {rows}"), "ORDER needs BY"),
        (format!("SELECT (RANK() OVER (ORDER BY ?sales, ) AS ?r) {rows}"), "empty key"),
        (format!("SELECT (RANK() OVER (?sales) AS ?r) {rows}"), "found `?sales`"),
        (format!("SELECT (RANK() OVER ()) {rows}"), "expected"),
        (format!("SELECT ?emp {rows} HAVING (RANK() OVER () = 1)"), "OVER is allowed in"),
        ("SELECT ?emp { ?emp ex:sales ?sales FILTER(RANK() OVER () = 1) }".to_owned(), "OVER is allowed in"),
        ("SELECT ?emp { ?emp ex:sales ?s FILTER EXISTS { SELECT (RANK() OVER () AS ?r) { ?s ?p ?o } } }".to_owned(), "OVER is allowed in"),
        (format!("SELECT (SUM(RANK() OVER ()) AS ?r) {rows}"), "OVER is allowed in"),
        (format!("SELECT * (SUM(?sales) AS ?t) (RANK() OVER () AS ?r) {rows}"), "GROUP BY"),
        (format!("SELECT (RANK() OVER (ORDER BY ?emp + RANK() OVER ()) AS ?r) {rows}"), "inside another one"),
        (format!("SELECT (SUM(RANK() OVER ()) OVER () AS ?r) {rows}"), "inside another one"),
        (format!("SELECT (RANK() OVER w AS ?r) {rows} WINDOW w AS (ORDER BY RANK() OVER w)"), "inside another one"),
        (format!("SELECT (COALESCE({} 1) AS ?r) {rows}", "RANK() OVER (), ".repeat(51)), "50 windows"),
    ] {
        let error = query_over(&g(), &format!("PREFIX ex: <http://ex/> {query}")).expect_err(&query);
        assert!(error.contains(expected), "{query}: {error}");
    }
    let line = query_over(
        &g(),
        "SELECT (RANK() OVER (\nORDER BY ?a\n) AS ?r)\n{ ?a ?b }",
    )
    .unwrap_err();
    assert!(line.contains(" 4:"), "{line}");
}

/// The names that stand for windows inside the engine never show.
#[test]
fn helper_variables_do_not_show() {
    let bind = "?emp ex:sales ?sales BIND(RANK() OVER (ORDER BY ?sales) > 2 AS ?high)";
    for query in [
        format!("SELECT * {{ {bind} }}"),
        format!("SELECT * (1 AS ?one) {{ {bind} }}"),
    ] {
        let result = query_over(&g(), &format!("PREFIX ex: <http://ex/> {query}")).unwrap();
        let vars: Vec<_> = result
            .vars
            .iter()
            .map(|v| v.as_str())
            .filter(|v| *v != "one")
            .collect();
        assert_eq!(vars, ["emp", "high", "sales"], "{query}");
    }
    let query = "SELECT (COUNT(DISTINCT *) AS ?n) { { SELECT (1 AS ?a) { ?emp ex:sales ?s } } BIND(ROW_NUMBER() OVER () > 2 AS ?high) }";
    assert_eq!(shown(&g(), query), "2");
}

/// The call that stands for a window is no function that a query can use.
#[test]
fn the_call_behind_a_window_checks_its_form() {
    for call in [
        "LAG 1 0 0 .",
        "SUM 1 0 0 .",
        "RANK 1 1 0 .",
        "NTILE 0 0 0 .",
        "COUNT 1 0 9 .",
        "LAG 1 99999999999999999999 0 .",
    ] {
        let query = format!(
            "SELECT ?x {{ SERVICE <urn:sparq:over> {{ BIND(<urn:sparq:over>(\"{call} RANGE UNBOUNDED PRECEDING\") AS ?x) }} }}"
        );
        assert!(query_over(&g(), &query).is_err(), "{call}");
        assert!(sparq_engine::query(&g(), &query).is_err(), "{call}");
    }
}

#[test]
fn names_and_strings_are_read_as_sparql_reads_them() {
    let rank = "(RANK() OVER (ORDER BY ?a) AS ?r)";
    for (query, expected) in [
        (
            r#"SELECT ?a @ { VALUES ?a { ex:over-rank ex:a\(b } FILTER(STR(?a) < 'http://ex/b') }"#,
            "a(b 1",
        ),
        (
            r#"SELECT (?a<3 && 1<?a AS ?x) @ { VALUES ?a { 2 } }"#,
            "true 1",
        ),
        (
            r#"SELECT ('''it's (OVER ('' ''' AS ?x) @ { VALUES ?a { 2 } }"#,
            "it's (OVER (''  1",
        ),
        (
            r#"SELECT ('\\' AS ?x) ("\"(" AS ?y) @ { VALUES ?a { <http://ex/RANK()OVER(> } }"#,
            r#"\ "( 1"#,
        ),
        (
            r#"SELECT ?over ?window @ { VALUES (?a ?over ?window) { (1 2 3) } } # )"#,
            "2 3 1",
        ),
        (
            r#"SELECT (STRLEN('x') AS ?window) @ { VALUES ?a { 1 } }"#,
            "1 1",
        ),
    ] {
        assert_eq!(shown(&g(), &query.replace('@', rank)), expected, "{query}");
    }
}

/// Windows make a pattern deeper than the parser allows for, so their number has a limit. The
/// deepest queries with windows must still fit in the stack of a thread.
#[test]
fn many_windows_fit_in_the_stack() {
    let run = || {
        let data = g();
        let run = |query: &str| query_over(&data, query).map(|result| result.rows.len());
        let select = |n| "(RANK() OVER (ORDER BY ?s) AS ?r) ".repeat(n);
        let named = |n: usize| {
            (0..n).fold(select(n), |text, i| {
                text.replacen("?r)", &format!("?r{i})"), 1)
            })
        };
        assert_eq!(run(&format!("SELECT {} {{ ?s ?p ?o }}", named(50))), Ok(10));
        assert!(run(&format!("SELECT {} {{ ?s ?p ?o }}", named(51)))
            .unwrap_err()
            .contains("50 windows"));
        let binds = |n: usize| {
            let part = |i| format!("BIND(RANK() OVER (ORDER BY ?s) AS ?r{i}) ?s ?p ?o . ");
            format!(
                "SELECT ?s {{ ?s ?p ?o . {} }}",
                (0..n).map(part).collect::<String>()
            )
        };
        assert_eq!(run(&binds(20)), Ok(10));
        assert!(run(&binds(21)).unwrap_err().contains("20 places"));
        let nested = |n| {
            (0..n).fold("?s ?p ?o".to_owned(), |text, i| {
                format!(
                    "{{ SELECT ?s {} {{ {text} }} }}",
                    select(1).replace("?r)", &format!("?r{i})"))
                )
            })
        };
        assert_eq!(run(&format!("SELECT ?s {{ {} }}", nested(20))), Ok(10));
        assert!(run(&format!("SELECT ?s {{ {} }}", nested(21)))
            .unwrap_err()
            .contains("20 places"));
    };
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

/// Broken queries give an error or an answer, and never a panic.
#[test]
fn a_broken_query_is_only_an_error() {
    let query = "SELECT * (LAG(?s, 1, \"é\") OVER w AS ?r) (NTILE(2) OVER (PARTITION BY ?p ORDER BY DESC(?s) ?o) AS ?n)
        { ?s ?p ?o <a:b> } WINDOW w AS (ORDER BY ?s, ?p DESC ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) ORDER BY '''x''' # c";
    let pieces: Vec<&str> = query
        .split_inclusive([' ', '(', ')', ',', '\'', '"', '{', '}', '?'])
        .collect();
    let mut seed = 1u64;
    let mut below = |n: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % n
    };
    for _ in 0..20_000 {
        let mut broken = pieces.clone();
        for _ in 0..below(4) + 1 {
            let (at, from) = (below(broken.len()), below(pieces.len()));
            match below(3) {
                0 => drop(broken.remove(at)),
                1 => broken.insert(at, pieces[from]),
                _ => broken[at] = pieces[from],
            }
        }
        drop(query_over(&Graph::new(), &broken.concat()));
    }
}
