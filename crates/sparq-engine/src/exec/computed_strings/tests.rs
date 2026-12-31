//! Every function that can grow its input, just below, at and above the bound, and the
//! ways to keep many long strings alive.

use super::super::{compile_expr, compiled_literal, dict, eval_compiled, extend_bindings, value_key, Bindings, CompiledExpr, Expression, LocalVocab, Row};
use super::*;
use crate::{
    query_json_with_budget, query_prepared_with_budget_detailed, BudgetExceeded, PreparedQuery,
    QueryBudget, QueryFailure, QueryResult,
};
use rustc_hash::FxHashSet;
use sparq_core::Graph;

thread_local! {
    /// Sets the bounds, on one string and on all together, without the row and vocabulary
    /// accounting of a byte budget.
    pub(super) static TEST_BOUNDS: std::cell::Cell<Option<(usize, usize)>> = const { std::cell::Cell::new(None) };
}

const REFUSED: QueryFailure = QueryFailure::Budget(BudgetExceeded::Bytes);

fn graph() -> Graph {
    Graph::load_str("<urn:s> <urn:p> 1 .", "turtle").unwrap()
}

/// `n` integers, so that an operator over them takes its parallel branch.
#[cfg(feature = "parallel")]
fn numbers(n: usize) -> Graph {
    use std::fmt::Write;
    let mut data = String::new();
    for i in 0..n {
        writeln!(data, "<urn:s> <urn:p> {i} .").unwrap();
    }
    Graph::load_str(&data, "turtle").unwrap()
}

fn capped(max_bytes: usize) -> QueryBudget {
    QueryBudget { max_bytes: Some(max_bytes), ..QueryBudget::unlimited() }
}

fn run(g: &Graph, q: &str, budget: &QueryBudget) -> Result<QueryResult, QueryFailure> {
    query_prepared_with_budget_detailed(g, &PreparedQuery::parse(q).unwrap(), budget)
}

fn cell(r: &QueryResult) -> String {
    match &r.rows[0][0] {
        Some(Term::Literal(l)) => l.value().to_string(),
        other => panic!("{other:?}"),
    }
}

/// The strings of the test sit in the query text, so only the result can cross the bound.
/// Its length is observed through STRLEN; nothing long is interned.
fn at_the_bound(expr: &str, bytes: usize) {
    let g = graph();
    for q in [
        format!("SELECT (STRLEN({expr}) AS ?n) {{}}"),
        format!("SELECT ?n {{ BIND(1 AS ?n) FILTER(STRLEN({expr}) >= 0) }}"),
        format!("SELECT ?n {{ BIND(1 AS ?n) }} ORDER BY STRLEN({expr})"),
        format!("SELECT ?n {{ BIND(1 AS ?n) FILTER(COALESCE(STRLEN({expr}), 0) >= 0) }}"),
        // A sub-expression of an aggregate, and an EXISTS inside a FILTER.
        format!("SELECT (SUM(STRLEN({expr})) AS ?n) {{ ?s ?p ?o }}"),
        format!("SELECT ?s {{ ?s ?p ?o FILTER EXISTS {{ ?s ?p ?x FILTER(STRLEN({expr}) >= 0) }} }}"),
    ] {
        for (cap, fits) in [(bytes + 1, true), (bytes, true), (bytes - 1, false)] {
            let got = run(&g, &q, &capped(cap));
            if fits {
                assert_eq!(got.unwrap_or_else(|e| panic!("{cap}: {e}: {q}")).rows.len(), 1, "{q}");
            } else {
                assert_eq!(got.unwrap_err(), REFUSED, "{q}");
            }
        }
    }
}

#[test]
fn each_growing_function_is_refused_just_above_the_bound() {
    let x = "x".repeat(300);
    at_the_bound(&format!("CONCAT('{x}', '{x}', '{x}')"), 900);
    at_the_bound(&format!("CONCAT('{x}', CONCAT('{x}', '{x}'))"), 900);
    // Case mapping: U+0390 upper-cases from 2 to 6 bytes, U+0130 lower-cases from 2 to 3.
    at_the_bound(&format!("UCASE('{}')", "\u{390}".repeat(200)), 1200);
    at_the_bound(&format!("LCASE('{}')", "\u{130}".repeat(400)), 1200);
    at_the_bound(&format!("ENCODE_FOR_URI('{}a')", " ".repeat(300)), 901);
    at_the_bound(&format!("ENCODE_FOR_URI('{}')", "-".repeat(700)), 700);
}

/// CONCAT takes over its first argument, also a stored one, only once its size is checked.
#[test]
fn a_first_argument_above_the_bound_is_refused() {
    let g = Graph::load_str(&format!("<urn:s> <urn:p> '{}' .", "x".repeat(900)), "turtle").unwrap();
    for (expr, bytes) in [("CONCAT(?o)", 900), ("CONCAT(?o, 'yz')", 902), ("CONCAT('', ?o, '')", 900)] {
        let q = format!("SELECT ({expr} AS ?n) {{ ?s ?p ?o }}");
        let got = |cap| with_bounds(cap, MAX_HELD_BYTES, || run(&g, &q, &QueryBudget::unlimited()));
        assert_eq!(cell(&got(bytes).unwrap()).len(), bytes, "{expr}");
        assert_eq!(got(bytes - 1).unwrap_err(), REFUSED, "{expr}");
    }
}

#[cfg(feature = "regex")]
#[test]
fn replace_is_refused_just_above_the_bound() {
    let x = "x".repeat(40);
    at_the_bound(&format!("REPLACE('{x}', 'x', '{x}')"), 1600);
    at_the_bound(&format!("REPLACE('a{x}b', 'x', '{x}')"), 1602);
    at_the_bound(&format!("REPLACE('{x}', '(x+)', '$1-$1\\\\$$1')"), 122);
    at_the_bound(&format!("REPLACE('{x}', 'y|$', '{x}{x}')"), 120);
}

/// The size-checked replacement gives the regex crate's result, also for odd references.
#[cfg(feature = "regex")]
#[test]
fn checked_replacement_equals_the_regex_crate() {
    let texts = ["", "x", "aXbXc", "2026-12-24 and 1999-01-02", "éxé日本xx", "aaaa"];
    let patterns = ["x", "", "a*", "(?P<y>\\d+)-(\\d+)", "(é)|(x)", "(?i)x"];
    let replacements = [
        "", "-", "$", "$$", "$$1", "$$$1", "$0", "$1", "$1x", "${1}x", "$y", "${y}", "a$2$1b",
        "${", "${1", "$ $1", "${a$1}$1", "${é}$0", "é$0日$", "$$$$$0", "$9$1$", "x${y}$${y}",
        "${$1", "$1$", "${}$0",
    ];
    for text in texts {
        for pattern in patterns {
            let re = regex::Regex::new(pattern).unwrap();
            for replacement in replacements {
                let expected = re.replace_all(text, replacement).into_owned();
                // The worst case exceeds this bound whenever it exceeds the exact length.
                let exact = ComputedStrings::new(Some(expected.len()));
                assert_eq!(
                    replace_all(&exact, &re, text, replacement).as_deref(),
                    Ok(expected.as_str()),
                    "{text:?} {pattern:?} {replacement:?}"
                );
                if let Some(short) = expected.len().checked_sub(1) {
                    let short = ComputedStrings::new(Some(short));
                    assert!(replace_all(&short, &re, text, replacement).is_err());
                }
            }
        }
    }
}

#[test]
fn group_concat_is_refused_just_above_the_bound() {
    let g = graph();
    let x = "x".repeat(300);
    let y = "y".repeat(300);
    let separator = "z".repeat(200);
    for (expr, bytes) in [
        ("GROUP_CONCAT(?v)".to_string(), 902),
        (format!("GROUP_CONCAT(?v; SEPARATOR='{separator}')"), 1300),
        ("GROUP_CONCAT(DISTINCT ?v; SEPARATOR='')".to_string(), 600),
        ("GROUP_CONCAT(CONCAT(?v, 'é'); SEPARATOR='')".to_string(), 906),
    ] {
        let q = format!("SELECT (STRLEN({expr}) AS ?n) {{ VALUES ?v {{ '{x}' '{y}' '{x}' }} }}");
        // The two VALUES terms are interned, which counts too. So set only the bound on one
        // string.
        for (cap, fits) in [(bytes + 1, true), (bytes, true), (bytes - 1, false)] {
            let got = with_bounds(cap, MAX_HELD_BYTES, || run(&g, &q, &QueryBudget::unlimited()));
            assert_eq!(got.err(), (!fits).then_some(REFUSED), "{cap} {q}");
        }
    }
}

/// A failed member leaves GROUP_CONCAT without an answer, so its text has no size to refuse. The
/// volatile aggregate takes the second query to the general path.
#[test]
fn group_concat_without_an_answer_is_not_refused() {
    let g = graph();
    for other in ["", "(COUNT(RAND()) AS ?r)"] {
        let q = |failing: &str| {
            format!(
                "SELECT (GROUP_CONCAT(IF(?v = {failing}, 1/0, STR(?v))) AS ?c) {other} \
                 {{ VALUES ?v {{ 1 22222222 33333333 44444444 }} }}"
            )
        };
        let bounded = |failing| with_bounds(20, MAX_HELD_BYTES, || run(&g, &q(failing), &QueryBudget::unlimited()));
        assert_eq!(bounded("1").unwrap().rows[0][0], None, "{other}");
        assert_eq!(bounded("0").unwrap_err(), REFUSED, "{other}");
    }
}

fn with_bounds<T>(string: usize, held: usize, f: impl FnOnce() -> T) -> T {
    TEST_BOUNDS.set(Some((string, held)));
    let result = f();
    TEST_BOUNDS.set(None);
    result
}

fn with_bound<T>(bound: usize, f: impl FnOnce() -> T) -> T {
    with_bounds(bound, bound, f)
}

/// The bound is exact for every kind of member that the ID-level fold reads by itself.
#[test]
fn id_level_group_concat_is_refused_just_above_the_bound() {
    let long = "x".repeat(500);
    let g = Graph::load_str(
        &format!("<urn:s> <urn:p> 0, 10, 12345, 'é', '{long}', <urn:iri/{long}>, true, 1.50 ."),
        "turtle",
    )
    .unwrap();
    for (q, column) in [
        ("SELECT (GROUP_CONCAT(?o; SEPARATOR=', ') AS ?c) { ?s ?p ?o }", 0),
        ("SELECT ?s (GROUP_CONCAT(DISTINCT ?o; SEPARATOR='') AS ?c) { ?s ?p ?o } GROUP BY ?s", 1),
        ("SELECT ?s (GROUP_CONCAT(?v) AS ?c) { ?s ?p ?o VALUES ?v { 'local' 7 } } GROUP BY ?s", 1),
    ] {
        let full = run(&g, q, &QueryBudget::unlimited()).unwrap();
        let Some(Term::Literal(text)) = &full.rows[0][column] else { panic!("{full:?}") };
        let bytes = text.value().len();
        for (cap, fits) in [(bytes + 1, true), (bytes, true), (bytes - 1, false)] {
            let got = with_bounds(cap, MAX_HELD_BYTES, || run(&g, q, &QueryBudget::unlimited()));
            if fits {
                assert_eq!(got.unwrap().rows, full.rows, "{q}");
            } else {
                assert_eq!(got.unwrap_err(), REFUSED, "{q}");
            }
        }
    }
}

/// Many groups with a long result each, serially and on Rayon workers.
#[cfg(feature = "parallel")]
#[test]
fn id_level_groups_hold_a_bounded_amount() {
    let long = "x".repeat(6 * 1024);
    for n in [40, super::super::PAR_THRESHOLD + 1] {
        let mut data = format!("<urn:s0> <urn:p> '{long}', '{long}y' .\n");
        for i in 0..n {
            data.push_str(&format!("<urn:s{}> <urn:q> '{long}', {i}, {} .\n", i % 40, i + n));
        }
        let g = Graph::load_str(&data, "turtle").unwrap();
        let q = "SELECT ?s (GROUP_CONCAT(?o) AS ?c) { ?s ?p ?o } GROUP BY ?s";
        assert_eq!(with_bound(200 * 1024, || run(&g, q, &QueryBudget::unlimited())).unwrap_err(), REFUSED);
        assert_eq!(with_bound(8 << 20, || run(&g, q, &QueryBudget::unlimited())).unwrap().rows.len(), 40);
    }
}

/// Without any budget the defaults apply: a doubling chain fails, it does not abort.
#[test]
fn a_doubling_chain_is_refused_by_default() {
    let g = graph();
    let mut body = String::from("BIND('0123456789abcdef' AS ?a0)");
    for i in 0..40 {
        body.push_str(&format!(" BIND(CONCAT(?a{i}, ?a{i}) AS ?a{})", i + 1));
    }
    let q = format!("SELECT (STRLEN(?a40) AS ?n) {{ {body} }}");
    assert_eq!(
        crate::query(&g, &q).err().as_deref(),
        Some("query budget exceeded (max-bytes)")
    );
    let json = || query_json_with_budget(&g, &q, &QueryBudget::unlimited());
    assert_eq!(with_bound(1 << 20, json).err().as_deref(), Some("query budget exceeded (max-bytes)"));
    // Neither the thread nor the next query keeps the refusal.
    assert_eq!(run(&g, "SELECT (1 AS ?n) {}", &QueryBudget::unlimited()).unwrap().rows.len(), 1);
    // The bound itself is allowed: 16 bytes doubled 22 times.
    let q = format!("SELECT (STRLEN(?a22) AS ?n) {{ {body} }}").replace(&body[body.find(" BIND(CONCAT(?a22").unwrap()..], "");
    assert_eq!(cell(&run(&g, &q, &QueryBudget::unlimited()).unwrap()), MAX_STRING_BYTES.to_string());
}

/// The bound on all long strings together, for every operator that keeps them.
#[test]
fn many_long_strings_are_refused_together() {
    let g = graph();
    let long = "x".repeat(11 * 1024); // 10 KiB counted (and a little more: the datatype)
    let rows = (0..40).map(|i| i.to_string()).collect::<Vec<_>>().join(" ");
    let column = format!("BIND('{long}' AS ?x) VALUES ?i {{ {rows} }}");
    for (q, what) in [
        (format!("SELECT (STRLEN(?y) AS ?n) {{ {column} BIND(CONCAT(?x, STR(?i)) AS ?y) }}"), "BIND"),
        (format!("SELECT ?i {{ {column} }} ORDER BY CONCAT(?x, STR(?i))"), "ORDER BY"),
        (format!("SELECT ?i {{ {column} }} ORDER BY ?x"), "ORDER BY ?x"),
        // ENCODE_FOR_URI leaves these strings as they are, and needs the general fold.
        (format!("SELECT (STRLEN(MAX(ENCODE_FOR_URI(CONCAT(?x, STR(?i))))) AS ?n) {{ {column} }}"), "MAX"),
        (format!("SELECT (COUNT(ENCODE_FOR_URI(CONCAT(?x, STR(?i)))) AS ?n) {{ {column} }}"), "COUNT"),
        (format!("SELECT ?i (GROUP_CONCAT(CONCAT(?x, STR(?i))) AS ?c) {{ {column} }} GROUP BY ?i"), "groups"),
        (format!("SELECT ?x {{ {column} }}"), "result"),
        (format!("SELECT ?i {{ {column} FILTER(<urn:f>({}) = 1) }}", vec!["?x"; 40].join(", ")), "arguments"),
    ] {
        let bounded = |max| with_bound(max, || run(&g, &q, &QueryBudget::unlimited()));
        assert_eq!(bounded(300 * 1024).err(), Some(REFUSED), "{what}");
        match bounded(3 << 20) {
            Ok(rows) => assert!(!rows.rows.is_empty(), "{what}"),
            Err(QueryFailure::Evaluation(m)) if what == "arguments" => assert!(m.contains("unsupported"), "{m}"),
            Err(e) => panic!("{what}: {e}"),
        }
    }
    let q = format!("SELECT ?x {{ {column} }}");
    let json = |max| with_bound(max, || query_json_with_budget(&g, &q, &QueryBudget::unlimited()));
    assert_eq!(json(300 * 1024).err().as_deref(), Some("query budget exceeded (max-bytes)"));
    assert!(json(3 << 20).is_ok());
}

/// Each level of a nested expression keeps an operand while it evaluates the next.
#[test]
fn nested_operands_are_refused_together() {
    // An unoptimized build needs more stack for this depth than a test thread has.
    let deep = std::thread::Builder::new().stack_size(64 << 20).spawn(nested_operands).unwrap();
    deep.join().unwrap();
}

fn nested_operands() {
    let g = graph();
    let long = "x".repeat(11 * 1024);
    let nest = |open: &str, close: &str| format!("{}1{}", open.repeat(60), close.repeat(60));
    for (expr, what) in [
        (nest("(?x = ", ")"), "="),
        (nest("(?x < ", ")"), "<"),
        (nest("sameTerm(?x, ", ")"), "sameTerm"),
        (nest("(?x IN (", "))"), "IN"),
        (nest("STRSTARTS(?x, STR(", "))"), "STRSTARTS"),
        (nest("CONCAT(?x, STR(", "))"), "CONCAT"),
    ] {
        for q in [
            format!("SELECT ?x {{ BIND('{long}' AS ?x) FILTER(!BOUND(?x) || COALESCE({expr}, true)) }}"),
            // Aggregates evaluate the expression tree rather than the compiled form.
            format!("SELECT (COUNT({expr}) AS ?n) {{ BIND('{long}' AS ?x) }}"),
        ] {
            let bounded = |max| with_bound(max, || run(&g, &q, &QueryBudget::unlimited()));
            assert_eq!(bounded(300 * 1024).err(), Some(REFUSED), "{what}");
            assert!(bounded(4 << 20).is_ok(), "{what}");
        }
    }
}

/// The strings of an ordinary column are never counted, however many there are.
#[test]
fn short_strings_do_not_count() {
    let g = graph();
    let rows = (0..500).map(|i| i.to_string()).collect::<Vec<_>>().join(" ");
    let q = format!(
        "SELECT ?i ?y {{ VALUES ?i {{ {rows} }} BIND(CONCAT('{}', STR(?i)) AS ?y) }} ORDER BY CONCAT(?y, 'z')",
        "x".repeat(FREE_BYTES - 50)
    );
    let result = with_bound(2048, || run(&g, &q, &QueryBudget::unlimited())).unwrap();
    assert_eq!(result.rows.len(), 500);
}

/// A stored string passing through the vocabulary is not a computed one.
#[test]
fn stored_strings_of_a_named_graph_do_not_count() {
    let mut data = String::new();
    for i in 0..40 {
        data.push_str(&format!("<urn:s{i}> <urn:p> \"{i}{}\" <urn:g> .\n", "x".repeat(11 * 1024)));
    }
    let g = Graph::load_dataset(&data, "nquads").unwrap();
    for q in [
        "SELECT ?o { GRAPH ?g { ?s ?p ?o } }",
        "SELECT ?o { GRAPH <urn:g> { ?s ?p ?o } } ORDER BY ?o",
        "SELECT (MAX(?o) AS ?m) (COUNT(DISTINCT ?o) AS ?n) { GRAPH <urn:g> { ?s ?p ?o } }",
    ] {
        with_bound(64 * 1024, || run(&g, q, &QueryBudget::unlimited())).unwrap();
    }
    let q = "SELECT ?y { GRAPH <urn:g> { ?s ?p ?o BIND(UCASE(?o) AS ?y) } }";
    assert_eq!(with_bound(64 * 1024, || run(&g, q, &QueryBudget::unlimited())).unwrap_err(), REFUSED);
}

#[test]
fn a_template_cannot_repeat_a_long_string_without_bound() {
    let g = graph();
    let long = "x".repeat(11 * 1024);
    let template = (0..40).map(|i| format!("<urn:s{i}> <urn:p> ?x .")).collect::<String>();
    let construct = |template: &str, max| {
        let q = format!("CONSTRUCT {{ {template} }} WHERE {{ BIND('{long}' AS ?x) }}");
        with_bound(max, || crate::construct(&g, &q))
    };
    assert_eq!(construct(&template, 300 * 1024).err().as_deref(), Some("query budget exceeded (max-bytes)"));
    assert_eq!(construct(&template, 1 << 20).unwrap().len(), 40);
    assert_eq!(construct("<urn:s> <urn:p> ?x", 300 * 1024).unwrap().len(), 1);
}

/// An extension function's result is bounded too. It has been allocated by then.
#[test]
fn an_extension_result_is_bounded() {
    let g = graph();
    let mut fns = crate::FunctionRegistry::new();
    fns.register("urn:f", |_: &[Term]| Ok(Term::Literal(Literal::new_simple_literal("x".repeat(5000)))));
    let q = "SELECT (STRLEN(<urn:f>()) AS ?n) {}";
    let bounded = |max| with_bound(max, || crate::with_functions(&fns, || run(&g, q, &QueryBudget::unlimited())));
    assert_eq!(bounded(4000).unwrap_err(), REFUSED);
    assert_eq!(cell(&bounded(6000).unwrap()), "5000");
}

/// A refusal on a Rayon worker reaches the query that installed the work, and only it.
#[cfg(feature = "parallel")]
#[test]
fn worker_refusals_are_typed() {
    let g = numbers(super::super::PAR_THRESHOLD + 1);
    let wide = "CONCAT('0123456789', IF(?o = 49999, '0123456789', ''))";
    for q in [
        format!("SELECT ?o {{ ?s ?p ?o FILTER(STRLEN({wide}) > 0) }}"),
        format!("SELECT ?y {{ ?s ?p ?o BIND(STRLEN({wide}) AS ?y) }}"),
        format!("SELECT ?o {{ ?s ?p ?o }} ORDER BY {wide}"),
        format!("SELECT ?o (MAX(STRLEN({wide})) AS ?y) {{ ?s ?p ?o }} GROUP BY ?o"),
    ] {
        let run = |max| with_bound(max, || run(&g, &q, &QueryBudget::unlimited()));
        assert_eq!(run(19).unwrap_err(), REFUSED, "{q}");
        assert_eq!(run(20).unwrap().rows.len(), super::super::PAR_THRESHOLD + 1, "{q}");
        let leaked = rayon::broadcast(|_| budget::with_budget(&QueryBudget::unlimited(), budget::failure));
        assert!(leaked.iter().all(Option::is_none));
    }
}

#[test]
fn an_explicit_budget_replaces_the_defaults() {
    let g = graph();
    let x = "x".repeat(3000);
    let q = format!("SELECT (STRLEN(CONCAT('{x}', '{x}')) AS ?n) {{}}");
    assert_eq!(run(&g, &q, &capped(5000)).unwrap_err(), REFUSED);
    assert_eq!(cell(&run(&g, &q, &capped(6000)).unwrap()), "6000");
    let strings = ComputedStrings::new(Some(usize::MAX - 1));
    assert!(strings.check_len(MAX_STRING_BYTES + 1).is_ok());
}

/// A pattern that the query computes has its own, much smaller bound. A constant does not.
#[cfg(feature = "regex")]
#[test]
fn a_long_computed_pattern_is_refused() {
    let g = graph();
    let half = "x".repeat(MAX_PATTERN_BYTES / 2);
    let run = |q: &str, budget| run(&g, q, &budget);
    for (pattern, fits) in [
        (format!("CONCAT('{half}', '{half}')"), true),
        (format!("CONCAT('{half}', '{half}', 'x')"), false),
        // Both evaluators: the second argument is a variable, inside and outside EXISTS.
        ("?p".to_string(), true),
        ("?long".to_string(), false),
        (format!("'{half}{half}x'"), true),
    ] {
        let bind = format!("BIND(CONCAT('{half}', '{half}') AS ?p) BIND(CONCAT(?p, 'x') AS ?long)");
        for q in [
            format!("SELECT ?s {{ {bind} ?s ?p1 ?o FILTER(!REGEX('y', {pattern})) }}"),
            format!("SELECT ?s {{ {bind} ?s ?p1 ?o FILTER(REPLACE('y', {pattern}, 'z') = 'y') }}"),
            format!("SELECT ?i {{ {bind} VALUES ?i {{ 'y' }} FILTER(COALESCE(!REGEX(?i, {pattern}), true)) }}"),
            format!("SELECT ?s {{ {bind} ?s ?p1 ?o FILTER EXISTS {{ ?s ?p2 ?o2 FILTER(!REGEX('y', {pattern})) }} }}"),
            format!("SELECT (COUNT(REGEX('y', {pattern})) AS ?n) {{ {bind} ?s ?p1 ?o }}"),
        ] {
            let got = run(&q, QueryBudget::unlimited());
            if fits {
                assert_eq!(got.unwrap().rows.len(), 1, "{q:.60}");
            } else {
                assert_eq!(got.unwrap_err(), REFUSED, "{q:.60}");
                // A raised budget raises the bound in proportion.
                assert_eq!(run(&q, capped(2 * MAX_HELD_BYTES)).unwrap().rows.len(), 1);
            }
        }
    }
}

/// The memo outlives the query, so computed patterns cannot pile up in it, while patterns
/// that a query writes, or reads from a table of rules, are compiled once.
#[cfg(feature = "regex")]
#[test]
fn the_regex_memo_holds_a_bounded_amount() {
    use super::super::regex_cache;
    let get = |pattern: &str, flags: &str, written| regex_cache::get(pattern, flags, written).is_some();
    for i in 0..60 {
        // A key of 5 MB, a program over the usual size, and an ordinary pattern.
        let (long, big) = ("i".repeat(5_000_000 + i), format!("\\w{{{}}}", 150 + i));
        for (pattern, flags) in [("a", &*long), (&*big, ""), (&*format!("^a{i}"), "")] {
            assert!(get(pattern, flags, false));
            let compiled = regex_cache::compile_count();
            assert!(get(pattern, flags, false));
            assert_eq!(regex_cache::compile_count(), compiled, "the last pattern stays");
        }
        let (all, held) = regex_cache::entries();
        assert!(all <= 64 && held <= 64 << 20, "{all} {held}");
    }
    // Too large for the regex crate itself, and invalid: both fail and are remembered.
    for pattern in ["\\w{99}{99}", "["] {
        assert!(!get(pattern, "", false));
        let compiled = regex_cache::compile_count();
        assert!(!get(pattern, "", false));
        assert_eq!(regex_cache::compile_count(), compiled);
    }
    // Many everyday patterns used in turn, as for the rows of a FILTER. Written ones may
    // even be large.
    for (written, count, repeat) in [(false, 40, "+"), (true, 20, "{150}")] {
        let patterns: Vec<String> = (0..count).map(|i| format!("^[\\w.+-]{repeat}@[\\w-]+\\.[\\w.]{{2,14}}{i}$")).collect();
        let before = regex_cache::compile_count();
        for _ in 0..3 {
            for pattern in &patterns {
                assert!(get(pattern, "i", written));
            }
        }
        assert_eq!(regex_cache::compile_count() - before, count, "written: {written}");
    }
}

/// The memo fills up to its bound exactly. Then the oldest computed patterns go, as many as needed.
#[cfg(feature = "regex")]
#[test]
fn the_regex_memo_drops_the_oldest_patterns_first() {
    use super::super::regex_cache;
    const HELD: usize = 64 << 20;
    const EACH: usize = 1 << 20;
    // Whether the pattern was still there. If not, it is now.
    let known = |pattern: &str, flags: &str, written| {
        let before = regex_cache::compile_count();
        assert!(regex_cache::get(pattern, flags, written).is_some());
        regex_cache::compile_count() == before
    };
    assert!(!known("written", "", true));
    let patterns: Vec<String> = (10..50).map(|i| format!("a{i}")).collect();
    let text = patterns.concat().len();
    assert!(patterns.iter().all(|p| !known(p, "", false)));
    assert_eq!(regex_cache::entries(), (41, 40 * EACH + text));
    let flags = "i".repeat(HELD - 41 * EACH - text - 1);
    assert!(!known("b", &flags, false));
    assert_eq!(regex_cache::entries(), (42, HELD));
    assert!(!known("a50", "", false));
    assert_eq!(regex_cache::entries(), (42, HELD));
    assert!(!known("a5123", "", false));
    assert_eq!(regex_cache::entries(), (41, HELD - EACH - 1));
    let left = [("written", "", true), ("a13", "", false), ("b", &*flags, false), ("a50", "", false)];
    assert!(left.iter().all(|(p, f, written)| known(p, f, *written)));
    assert!(["a10", "a11", "a12"].iter().all(|p| !known(p, "", false)));
}

/// Each level of nested EXISTS shares the outer terms, and the first copy is counted.
#[test]
fn nested_exists_does_not_copy_the_outer_strings_at_each_level() {
    let g = graph();
    let long = "x".repeat(101 * 1024);
    let nested = |levels: usize| {
        let mut body = "?s ?p ?o FILTER(STRLEN(?a) > 5)".to_string();
        for _ in 0..levels {
            body = format!("?s ?p ?o FILTER EXISTS {{ {body} }}");
        }
        format!("ASK {{ BIND('{long}' AS ?a) {body} }}")
    };
    let ask = |q: &str, max| with_bound(max, || crate::ask(&g, q));
    // Two copies in the vocabulary and one for all levels.
    assert_eq!(ask(&nested(12), 350 * 1024), Ok(true));
    assert_eq!(ask(&nested(0), 250 * 1024), Ok(true));
    for levels in [1, 12] {
        assert_eq!(ask(&nested(levels), 250 * 1024).unwrap_err(), "query budget exceeded (max-bytes)");
    }
}

/// A group that runs once for all solutions copies their terms, unless they are very long or
/// the copies could exceed the bound.
#[test]
fn a_group_for_all_solutions_copies_few_long_strings() {
    use crate::exec::exists_group::KEYED;
    let g = graph();
    let rows = (0..40).map(|i| i.to_string()).collect::<Vec<_>>().join(" ");
    let run = |length: usize, max: usize| {
        let q = format!(
            "SELECT * {{ VALUES ?i {{ {rows} }} BIND(CONCAT('{}', STR(?i)) AS ?a) \
             FILTER EXISTS {{ ?s ?p ?o OPTIONAL {{ ?s ?p ?n FILTER(CONCAT(?a, STR(?i)) != ?a) }} FILTER(BOUND(?n)) }} }}",
            "x".repeat(length)
        );
        KEYED.set(0);
        let r = with_bound(max << 10, || crate::query(&g, &q)).unwrap();
        assert_eq!(r.rows.len(), 40);
        KEYED.get()
    };
    // The vocabulary has each string twice.
    assert_eq!((run(1 << 10, 1 << 20), run(1 << 10, 150), run(1 << 10, 120)), (1, 1, 0));
    assert_eq!((run(2 << 10, 1 << 20), run(3 << 10, 1 << 20)), (1, 0));
}

/// An expression inside EXISTS shares a long outer term too, with the same answer.
#[test]
fn a_captured_long_string_is_shared_by_its_uses() {
    let mut local = LocalVocab::default();
    let v = oxrdf::Variable::new("a").unwrap();
    let term = std::sync::Arc::new(Term::Literal(Literal::new_simple_literal("x".repeat(5000))));
    local.correlation.insert(v.clone(), term.clone());
    let b = Bindings::unsorted(Vec::new(), Vec::new());
    let uses = vec![Expression::Variable(v); 50];
    let compiled = compile_expr(&Expression::Coalesce(uses), &b, &local);
    assert_eq!(std::sync::Arc::strong_count(&term), 52);
    let g = graph();
    assert!(matches!(eval_compiled(&g, &local, &b, &[], &compiled), Ok(Value::Term(t)) if t == *term));
}

/// A constant of the template is copied for every solution, but a repeated triple is not.
#[test]
fn a_template_constant_is_counted_for_every_new_triple() {
    let data = (0..40).map(|i| format!("<urn:s{i}> <urn:p> {i} .")).collect::<String>();
    let g = Graph::load_str(&data, "turtle").unwrap();
    let long = "k".repeat(11 * 1024);
    let construct = |template: &str, max| {
        let q = format!("CONSTRUCT {{ {template} }} WHERE {{ ?s <urn:p> ?o }}");
        with_bound(max, || crate::construct(&g, &q))
    };
    for template in [
        format!("?s <urn:q> '{long}'"),
        format!("?s <urn:{long}> ?o"),
        format!("<urn:{long}> <urn:q> ?o"),
        format!("?s <urn:q> <<( <urn:s> <urn:{long}> ?o )>>"),
    ] {
        assert_eq!(construct(&template, 300 * 1024).err().as_deref(), Some("query budget exceeded (max-bytes)"));
        assert_eq!(construct(&template, 1 << 20).unwrap().len(), 40);
    }
    let same = format!("<urn:s> <urn:q> '{long}' . ?s <urn:q> ?o . <urn:s> <urn:q> '{long}'");
    let triples = construct(&same, 100 * 1024).unwrap();
    assert_eq!(triples.len(), 41);
    let distinct: FxHashSet<_> = triples.iter().collect();
    assert_eq!(distinct.len(), 41);
}

#[test]
fn positions_find_equal_items_also_when_hashes_collide() {
    for buckets in [1, 7, u64::MAX] {
        let mut kept: Vec<u64> = Vec::new();
        let mut positions = Positions::default();
        for i in 0..400u64 {
            let item = i * i % 101;
            let new = !kept.contains(&item);
            assert_eq!(positions.insert(item % buckets, |at| kept[at] == item), new);
            if new {
                kept.push(item);
            }
        }
    }
}

/// DISTINCT in an aggregate holds each string once, whatever its escaped form would take.
#[test]
fn distinct_members_are_held_once() {
    let g = graph();
    let long = "\\u0001".repeat(10 * 1024);
    let rows = (0..20).map(|i| i.to_string()).collect::<Vec<_>>().join(" ");
    for aggregate in ["COUNT(DISTINCT CONCAT(?x, STR(?i)))", "STRLEN(MAX(DISTINCT CONCAT(?x, STR(?i))))"] {
        let q = format!("SELECT ({aggregate} AS ?n) {{ BIND('{long}' AS ?x) VALUES ?i {{ {rows} {rows} }} }}");
        // 20 distinct members of 10 KiB, and two copies of ?x.
        let bounded = |max| with_bound(max, || run(&g, &q, &QueryBudget::unlimited()));
        assert_eq!(bounded(180 * 1024).unwrap_err(), REFUSED);
        assert_eq!(bounded(300 * 1024).unwrap().rows.len(), 1);
    }
}

/// The members that DISTINCT keeps are those with different keys.
#[test]
fn distinct_members_match_their_keys() {
    let g = graph();
    let values = [
        "'a'", "'a'@en", "'a'@EN", "'a'@en--ltr", "'a'^^<urn:t>", "'a'^^<http://www.w3.org/2001/XMLSchema#string>",
        "<urn:b>", "<urn:a>", "'\\n'", "'\\\\n'", "'\\u0001'", "'\"'", "1", "01", "1.0", "'1'", "1e0", "true", "'true'",
        "'x\\ty'@en", "'a'", "1", "<urn:a>", "true",
    ];
    let q = |select: &str| {
        format!("SELECT {select} {{ VALUES ?v {{ {} }} }}", values.join(" "))
    };
    for expr in ["?v", "STR(?v)", "UCASE(?v)", "?v + 1", "ISIRI(?v)", "COALESCE(?v + 0, ?v)", "IF(ISNUMERIC(?v), ?v * 1, ?v)"] {
        let all = run(&g, &q(&format!("({expr} AS ?x)")), &QueryBudget::unlimited()).unwrap();
        let keys: FxHashSet<String> =
            all.rows.iter().filter_map(|r| r[0].as_ref()).map(|t| t.to_string()).collect();
        let n = run(&g, &q(&format!("(COUNT(DISTINCT {expr}) AS ?n)")), &QueryBudget::unlimited()).unwrap();
        assert_eq!(cell(&n), keys.len().to_string(), "{expr}");
    }
}

/// A row is refused at the aggregate that crosses the bound, before the next one is computed.
#[test]
fn each_aggregate_of_a_row_is_checked() {
    let g = graph();
    let x = "x".repeat(20 * 1024);
    let mut fns = crate::FunctionRegistry::new();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = calls.clone();
    fns.register("urn:f", move |args: &[Term]| {
        counter.fetch_add(1, Relaxed);
        Ok(args[0].clone())
    });
    let select = (0..30)
        .map(|i| format!("(MAX(<urn:f>(CONCAT('{x}', STR(?o), '{i}'))) AS ?m{i})"))
        .collect::<String>();
    let q = format!("SELECT {select} {{ ?s ?p ?o }}");
    let got = with_bound(100 * 1024, || crate::with_functions(&fns, || run(&g, &q, &QueryBudget::unlimited())));
    assert_eq!(got.unwrap_err(), REFUSED);
    assert!(calls.load(Relaxed) <= 4, "{calls:?}");
}

/// Folds and sorts that evaluate an expression themselves count what they keep, and nothing else.
#[cfg(not(any(target_arch = "wasm32", feature = "vectorized")))]
#[test]
fn quick_folds_and_sorts_count_what_they_keep() {
    let g = graph();
    let long = "x".repeat(10 * 1024);
    let rows = (0..300).map(|i| i.to_string()).collect::<Vec<_>>().join(" ");
    let column = format!("BIND('{long}' AS ?x) VALUES ?i {{ {rows} }}");
    let y = "CONCAT(?x, STR(?i))";
    // 300 strings of 10 KiB make about 3 MiB. An interned one takes twice its size.
    for (q, refused, fits) in [
        (format!("SELECT (STRLEN(MAX({y})) AS ?n) {{ {column} }}"), 20, 100),
        (format!("SELECT (COUNT({y}) AS ?n) {{ {column} }}"), 20, 100),
        (format!("SELECT (COUNT(DISTINCT {y}) AS ?n) {{ {column} }}"), 2800, 3300),
        (format!("SELECT (STRLEN(GROUP_CONCAT({y})) AS ?n) {{ {column} }}"), 2800, 9500),
        (format!("SELECT ?i (MAX({y}) AS ?m) {{ {column} }} GROUP BY ?i"), 5800, 10_000),
        (format!("SELECT ?i {{ {column} }} ORDER BY {y}"), 2800, 3300),
        (format!("SELECT ?i {{ {column} }} ORDER BY ?i {y}"), 2800, 3300),
    ] {
        let bounded = |kib: usize| with_bound(kib << 10, || run(&g, &q, &QueryBudget::unlimited()));
        assert_eq!(bounded(refused).err(), Some(REFUSED), "{}", &q[..60]);
        assert!(!bounded(fits).unwrap().rows.is_empty(), "{}", &q[..60]);
        // One attempt under an explicit cap leaves the other one the whole allowance.
        let cap = QueryBudget { max_bytes: Some(64 << 20), ..Default::default() };
        assert_eq!(run(&g, &q, &cap).unwrap().rows, bounded(fits).unwrap().rows);
    }
}

/// Every check passes at its bound, and one byte more ends the whole query like `max_bytes`.
#[test]
fn each_check_refuses_one_byte_above_its_bound() {
    let refused = |r: Result<(), String>| {
        let failed = r.is_err();
        assert!(!failed || r == Err(budget::refuse_string()));
        failed
    };
    let strings = with_bounds(12, 40, ComputedStrings::default);
    assert!(!refused(strings.check_len(12)));
    assert!(refused(strings.check_len(13)));
    // One escaped byte takes three, and an unreserved one stays as it is.
    assert!(!refused(check_encode_for_uri(&strings, "aaaaaa  ")));
    assert!(refused(check_encode_for_uri(&strings, "aaaaaaa  ")));
    strings.reset(40);
    assert!(!refused(strings.check_held()));
    strings.reset(41);
    assert!(refused(strings.check_held()));
    #[cfg(feature = "regex")]
    {
        assert!(!refused(strings.check_pattern(MAX_PATTERN_BYTES)));
        assert!(refused(strings.check_pattern(MAX_PATTERN_BYTES + 1)));
    }
    let failed = budget::with_budget(&QueryBudget::unlimited(), || {
        let before = budget::failure();
        budget::refuse_string();
        (before, budget::failure())
    });
    assert_eq!(failed, (None, Some(REFUSED)));
}

fn text_of(bytes: usize) -> Term {
    // The datatype counts too.
    let datatype = oxrdf::vocab::xsd::STRING.as_str().len();
    Literal::new_simple_literal("x".repeat(bytes - datatype)).into()
}

#[test]
fn a_term_counts_all_its_text() {
    let node = |n: usize| oxrdf::NamedNode::new_unchecked("n".repeat(n));
    let tagged = Literal::new_language_tagged_literal_unchecked("abcde", "en-gb");
    let tag = tagged.datatype().as_str().len() + 5;
    let blank = oxrdf::BlankNode::new_unchecked("b".repeat(11));
    for (term, bytes) in [
        (node(7).into(), 7),
        (blank.clone().into(), 11),
        (tagged.clone().into(), 5 + tag),
        (oxrdf::Triple::new(node(3), node(19), tagged).into(), 3 + 19 + 5 + tag),
        (oxrdf::Triple::new(blank, node(2), node(23)).into(), 11 + 2 + 23),
    ] {
        assert_eq!(term_bytes(&term), bytes, "{term}");
        // The other count, of the heap, leaves out the value itself, and writes a triple term out.
        #[cfg(not(any(target_arch = "wasm32", feature = "vectorized")))]
        if !matches!(term, Term::Triple(_)) {
            assert_eq!(super::super::borrowed::Computed::Value(Value::Term(term)).heap_bytes(), bytes);
        }
    }
    for (bytes, long) in [(SMALL_BYTES, false), (SMALL_BYTES + 1, true)] {
        assert_eq!(is_long(&text_of(bytes)), long);
        #[cfg(feature = "parallel")]
        assert_eq!(counted_alone(bytes), if long { bytes - FREE_BYTES } else { 0 });
    }
}

/// What is held reaches the bound exactly, one byte more is refused, and all of it is given back.
#[test]
fn what_is_held_is_counted_exactly() {
    let term = text_of(5000);
    let bytes = counted(5000);
    let with_room_for = |held: usize| with_bounds(usize::MAX, held, ComputedStrings::default);
    for (held, fits) in [(bytes, true), (bytes - 1, false)] {
        let strings = with_room_for(held);
        assert_eq!(strings.hold_bytes(bytes).is_ok(), fits);
        assert_eq!(strings.mark(), bytes);
        #[cfg(feature = "parallel")]
        {
            strings.release(bytes);
            assert_eq!(strings.mark(), 0);
            assert_eq!(strings.hold(&term).is_ok(), fits);
            assert!(strings.hold(&text_of(SMALL_BYTES)).is_ok());
            assert_eq!(strings.mark(), bytes);
        }
        #[cfg(all(feature = "parallel", not(any(target_arch = "wasm32", feature = "vectorized"))))]
        {
            strings.release(bytes);
            assert_eq!(strings.try_hold(&term), fits);
            assert!(strings.try_hold(&text_of(SMALL_BYTES)));
            assert_eq!(strings.mark(), bytes);
        }
        let mut template = TemplateBytes { max: held + 7, bytes: 0 };
        assert_eq!(template.add(7, [&term].into_iter()).is_ok(), fits);
    }
    // An interned term is stored twice, and each copy in the result counts once.
    for (held, fits) in [(4 * bytes, true), (4 * bytes - 1, false)] {
        let mut strings = with_room_for(held);
        let (short, long) = (LOCAL_BASE + 1, LOCAL_BASE + 2);
        strings.retain(short, &text_of(FREE_BYTES));
        strings.retain(long, &term);
        assert_eq!((strings.long_bytes(short), strings.long_bytes(long)), (0, bytes));
        assert_eq!(strings.mark(), 2 * bytes);
        let row = [long, short, long];
        let output = strings.check_output([&row[..]].into_iter(), &[Some(0), None, Some(1), Some(2)]);
        assert_eq!(output.is_ok(), fits);
        let other = with_room_for(held);
        other.hold_id_of(&strings, long).unwrap();
        assert_eq!(other.mark(), bytes);
        #[cfg(not(target_arch = "wasm32"))]
        {
            strings.forget_from(3);
            assert_eq!(strings.mark(), 2 * bytes);
            strings.forget_from(2);
            assert_eq!((strings.mark(), strings.long_bytes(long)), (0, 0));
        }
    }
}

/// A guard counts long strings at once and short ones in batches, and gives both back.
#[test]
fn a_guard_counts_and_gives_back() {
    let mut strings = with_bounds(usize::MAX, usize::MAX, ComputedStrings::default);
    let long = LOCAL_BASE;
    strings.retain(long, &text_of(5000));
    let before = strings.mark();
    let guard = strings.scoped();
    let held = || strings.mark() - before;
    guard.add_id(long).unwrap();
    assert_eq!(held(), counted(5000));
    guard.add(SMALL_BYTES + 1).unwrap();
    assert_eq!(held(), counted(5000) + SMALL_BYTES + 1);
    drop(guard);
    assert_eq!(held(), 0);
    let guard = strings.scoped();
    let batch = SMALL_BATCH / SMALL_BYTES;
    for i in 1..=2 * batch {
        guard.add(SMALL_BYTES).unwrap();
        assert_eq!(held(), i / batch * SMALL_BATCH, "{i}");
    }
    drop(guard);
    assert_eq!(held(), 0);
    let guard = strings.scoped();
    for (len, count) in [(SMALL_BYTES, 0), (SMALL_BYTES + 1, counted(SMALL_BYTES + 1)), (9000, counted(9000))] {
        guard.grow_to(len).unwrap();
        assert_eq!(held(), count, "{len}");
    }
}

/// A string keeps a little room to grow, and gives back more than that.
#[test]
fn a_finished_string_keeps_little_spare_room() {
    for (spare, kept) in [(SMALL_BYTES, true), (SMALL_BYTES + 1, false), (100 * SMALL_BYTES, false)] {
        let mut text = String::with_capacity(5 + spare);
        text.push_str("abcde");
        assert_eq!(text.capacity(), 5 + spare);
        let text = compact(text);
        assert_eq!(text, "abcde");
        assert_eq!(text.capacity() == 5 + spare, kept, "{spare}");
    }
}

#[cfg(feature = "regex")]
#[test]
fn a_replacement_is_cut_between_its_references() {
    for (text, pieces) in [
        ("abc${12}$1", &["abc${12}", "$1"][..]),
        ("$1abc${12}de$$f${3", &["$1abc", "${12}de", "$$f", "${3"]),
        ("abc", &["abc"]),
        ("", &[]),
    ] {
        assert_eq!(reference_pieces(text).collect::<Vec<_>>(), pieces, "{text}");
    }
}

/// A fold stops at the member that crosses the bound, also while its text still grows.
#[cfg(not(any(target_arch = "wasm32", feature = "vectorized")))]
#[test]
fn a_quick_fold_counts_the_text_it_is_building() {
    use super::super::{borrowed::Computed, id_groups};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    let members: Vec<u32> = (0..300).collect();
    for (distinct, stop) in [(false, 100), (true, 50)] {
        let plan = id_groups::Plan { fold: id_groups::Fold::Concat(""), col: None, arg: None, distinct };
        let strings = with_bounds(usize::MAX, 100 * 10_000 + 5000, ComputedStrings::default);
        let calls = AtomicUsize::new(0);
        let done = id_groups::fold_values(&plan, &members, 1, None, &strings, |m| {
            calls.fetch_add(1, Relaxed);
            Ok(Computed::Text(format!("{m:010000}").into(), None))
        });
        assert!(done.is_err());
        let calls = calls.into_inner();
        assert!((stop - 5..=stop + 1).contains(&calls), "{distinct} {calls}");
    }
}

/// Values that workers have made count until the consumer takes them, and no longer.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pending_values_count_until_they_are_consumed() {
    use super::super::{borrowed::Computed, computed};
    let bytes = 4000;
    let block = computed::BLOCK * counted(bytes);
    let rows = vec![(); 51_234];
    let eval = |_: &()| Ok(Computed::Text("a".repeat(bytes).into(), None));
    for (max, ok) in [(block - 1, !cfg!(feature = "parallel")), (block, true)] {
        let strings = with_bound(max, ComputedStrings::default);
        let mut n = 0;
        let done = computed::evaluate(&rows, 1, eval, &strings, &mut None, |_, _| {
            n += 1;
            Ok(true)
        });
        assert_eq!(done.is_ok(), ok);
        assert_eq!(n, if ok { rows.len() } else { 0 });
        if ok {
            assert_eq!(strings.mark(), 0);
        }
    }
}

/// A quick grouping that a byte cap turns away leaves nothing counted for the general one.
/// The equal answers of a group are interned once, so the cap is reached between them.
#[cfg(not(any(target_arch = "wasm32", feature = "vectorized")))]
#[test]
fn a_declined_grouping_gives_back_what_it_counted() {
    use super::super::{budget::with_query_budget, id_groups};
    use spargebra::algebra::{AggregateExpression, AggregateFunction};
    let g = graph();
    let [x, i, a, b, c] = ["x", "i", "a", "b", "c"].map(oxrdf::Variable::new_unchecked);
    let expr = filter_expression("CONCAT(?x, STR(?i))");
    let aggregates = [(a, AggregateFunction::Min), (b, AggregateFunction::Max), (c, AggregateFunction::Sample)]
        .map(|(slot, name)| (slot, AggregateExpression::FunctionCall { name, expr: expr.clone(), distinct: false }));
    for (cap, done) in [(64 << 20, true), (1 << 20, false)] {
        with_bounds(usize::MAX, usize::MAX, || {
            let mut local = LocalVocab::for_dataset(&g);
            let long = local.intern(Term::Literal(Literal::new_simple_literal("x".repeat(9000))));
            let rows = (0..300)
                .map(|n| Row::from_slice(&[local.intern(Term::Literal(Literal::from(n))), long]))
                .collect();
            let b = Bindings::unsorted(vec![i.clone(), x.clone()], rows);
            let before = local.strings.mark();
            let cap = QueryBudget { max_bytes: Some(cap), ..Default::default() };
            let rows = with_query_budget(&cap, crate::EbvSemantics::Rec2013, true, || {
                id_groups::try_group_rows(&g, &mut local, &b, std::slice::from_ref(&i), &aggregates)
            });
            assert_eq!(rows.unwrap().is_some(), done);
            assert_eq!(local.strings.mark() == before, !done);
        });
    }
}

/// A computed sort gives back what it counted, also when a value without a key stops it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_sort_gives_back_what_it_counted() {
    use super::super::order_keys;
    let g = graph();
    let x = oxrdf::Variable::new_unchecked("x");
    let node = oxrdf::NamedNode::new_unchecked("urn:n");
    let triple = oxrdf::Triple::new(node.clone(), node.clone(), node);
    for term in [Literal::new_simple_literal("a").into(), Term::from(triple)] {
        let mut local = LocalVocab::for_dataset(&g);
        let long = local.intern(Term::Literal(Literal::new_simple_literal("x".repeat(9000))));
        let last = local.intern(term.clone());
        let mut rows: Vec<Row> = (0..300).map(|_| Row::from_slice(&[long])).collect();
        rows.push(Row::from_slice(&[last]));
        let mut b = Bindings::unsorted(vec![x.clone()], rows);
        let e = Expression::Coalesce(vec![Expression::Variable(x.clone())]);
        let e = match term {
            Term::Triple(_) => CompiledExpr::Coalesce(vec![compile_expr(&e, &b, &local)]),
            _ => compile_expr(&filter_expression("UCASE(?x)"), &b, &local),
        };
        let before = local.strings.mark();
        let sorted = order_keys::try_order_ids(&g, &local, &mut b, &[(false, e)], 1, None).unwrap();
        assert_eq!(sorted, matches!(term, Term::Literal(_)));
        assert_eq!(local.strings.mark(), before);
    }
}

/// A quick evaluation leaves a long intermediate string to the evaluator that counts it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn quick_text_functions_decline_long_strings() {
    use super::super::{borrowed, Value};
    let value = "é".repeat(20 * 1024);
    let iri = format!("urn:{value}");
    let g = Graph::load_str(&format!("<urn:s> <urn:p> 'a{value}', 'b' . <{iri}> <urn:q> 1 ."), "turtle").unwrap();
    let x = oxrdf::Variable::new_unchecked("x");
    let id = |t: Term| g.id_of(&t).unwrap();
    let long = id(Literal::new_simple_literal(format!("a{value}")).into());
    let short = id(Literal::new_simple_literal("b").into());
    let iri = id(oxrdf::NamedNode::new_unchecked(&iri).into());
    let local = LocalVocab::for_dataset(&g);
    for (e, id, quick) in [
        ("STRLEN(UCASE(?x))", long, false),
        ("STRLEN(UCASE(?x))", short, true),
        ("STRLEN(STR(?x))", long, true),
        ("STRLEN(STR(?x))", iri, true),
    ] {
        let b = Bindings::unsorted(vec![x.clone()], vec![Row::from_slice(&[id])]);
        let compiled = compile_expr(&filter_expression(e), &b, &local);
        let CompiledExpr::FunctionCall(f, args) = &compiled else { panic!("{e}") };
        let call = || borrowed::call::<Value>(&g, &b.rows[0], f, args).is_some();
        assert_eq!(call(), quick, "{e}");
        // A lower bound of the query applies too.
        assert_eq!(with_bound(2, call), id != iri && e.contains("STR("), "{e}");
        assert!(matches!(eval_compiled(&g, &local, &b, &b.rows[0], &compiled), Ok(Value::Num(_))));
    }
}

/// Strings below 1 KiB count in every operator that keeps many of them.
#[test]
fn many_medium_strings_are_refused_together() {
    let g = graph();
    let medium = "x".repeat(900);
    let rows = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(" ");
    let column = format!("BIND('{medium}' AS ?x) VALUES ?i {{ {} }}", rows(400));
    let binds = (0..10).map(|c| format!("BIND(CONCAT(?x, STR(?i), '-{c}') AS ?c{c}) ")).collect::<String>();
    let keys = (0..10).map(|c| format!("CONCAT(?x, STR(?i), '-{c}') ")).collect::<String>();
    let maxes = (0..10).map(|c| format!("(MAX(CONCAT(?x, STR(?i), '-{c}')) AS ?m{c})")).collect::<String>();
    let copies = (0..10).map(|c| format!("(?x AS ?c{c})")).collect::<String>();
    for (q, kib) in [
        (format!("SELECT (COUNT(*) AS ?n) {{ VALUES ?i {{ {} }} BIND('{medium}' AS ?x) {binds} }}", rows(40)), 300),
        (format!("SELECT ?i {{ {column} }} ORDER BY {keys}"), 1000),
        (format!("SELECT ?i {{ {column} BIND(CONCAT(?x, STR(?i)) AS ?y) }} ORDER BY ENCODE_FOR_URI(?y)"), 900),
        (format!("SELECT (COUNT(ENCODE_FOR_URI(CONCAT(?x, STR(?i)))) AS ?n) {{ {column} }}"), 200),
        (format!("SELECT (COUNT(DISTINCT CONCAT(?x, STR(?i))) AS ?n) {{ {column} }}"), 200),
        (format!("SELECT ?i {maxes} {{ {column} }} GROUP BY ?i"), 1000),
        (format!("SELECT {copies} {{ {column} }}"), 1000),
        (format!("SELECT ?i {{ BIND('{medium}' AS ?x) VALUES ?i {{ 1 }} FILTER(<urn:f>({}) = 1) }}", vec!["?x"; 400].join(", ")), 200),
    ] {
        let bounded = |max| with_bound(max, || run(&g, &q, &QueryBudget::unlimited()));
        assert_eq!(bounded(kib * 1024).err(), Some(REFUSED), "{}", &q[q.len() - 60..]);
        match bounded(16 << 20) {
            Ok(rows) => assert!(!rows.rows.is_empty(), "{}", &q[q.len() - 60..]),
            Err(QueryFailure::Evaluation(m)) => assert!(m.contains("unsupported"), "{m}"),
            Err(e) => panic!("{}: {e}", &q[q.len() - 60..]),
        }
    }
}

fn filter_expression(e: &str) -> Expression {
    use spargebra::{algebra::GraphPattern as G, Query::Select};
    let q = PreparedQuery::parse(&format!("SELECT ?n {{ FILTER({e}) }}")).unwrap();
    let Select { pattern: G::Project { inner, .. }, .. } = q.query() else { panic!("{e}") };
    let G::Filter { expr, .. } = &**inner else { panic!("{e}") };
    expr.clone()
}

/// BIND interns in batches: the ids, and the row that each value belongs to, stay the same.
#[test]
fn a_bind_over_several_batches_keeps_its_rows() {
    let rows = 120_003;
    let g = graph();
    let mut local = LocalVocab::default();
    let first = local.intern(Term::Literal(Literal::new_simple_literal("a")));
    let vars = vec![oxrdf::Variable::new("n").unwrap()];
    let b = Bindings::unsorted(vars, (0..rows).map(|i| Row::from_slice(&[dict::INLINE_BASE + i % 70_000])).collect());
    let v = |n: &str| oxrdf::Variable::new(n).unwrap();
    let out = extend_bindings(&g, &mut local, b, &v("s"), &filter_expression("CONCAT('v', STR(?n))")).unwrap();
    let out = extend_bindings(&g, &mut local, out, &v("b"), &filter_expression("BNODE('x')")).unwrap();
    assert_eq!(out.rows.len(), rows as usize);
    let mut nodes = FxHashSet::default();
    for (i, row) in out.rows.iter().enumerate() {
        let n = i as u32 % 70_000;
        assert_eq!(row[1], first + 1 + n);
        assert!(nodes.insert(row[2]), "a fresh node for each row");
    }
    let Term::Literal(l) = local.term(out.rows[100_000][1]) else { panic!() };
    assert_eq!(l.value(), "v30000");
}

/// A BIND notices a cancelled query itself, below and above the parallel threshold.
#[test]
fn a_bind_stops_when_the_query_is_cancelled() {
    let g = graph();
    let v = |n: &str| oxrdf::Variable::new(n).unwrap();
    let cancelled = QueryBudget::cancelled_by(std::sync::Arc::new(true.into()));
    for rows in [3, 120_003] {
        let mut local = LocalVocab::default();
        let b = Bindings::unsorted(vec![v("n")], (0..rows).map(|i| Row::from_slice(&[dict::INLINE_BASE + i])).collect());
        let out = crate::exec::budget::with_budget(&cancelled, || {
            extend_bindings(&g, &mut local, b, &v("s"), &filter_expression("CONCAT('v', STR(?n))")).map(|b| b.rows.len())
        });
        assert_eq!(out, Err("query budget exceeded (cancelled)".into()), "{rows} rows");
        // The parallel path may finish the batch that it is in.
        assert!(local.terms.len() < 60_000, "{}", local.terms.len());
    }
}

/// A long outer term is not compiled as a constant, which has shortcuts for comparisons.
/// Both forms give the same value.
#[test]
fn a_long_captured_term_compares_like_a_constant() {
    let zeros = "0".repeat(2000);
    let typed = |s: String, t: oxrdf::NamedNodeRef| Term::from(Literal::new_typed_literal(s, t));
    let xsd = |t: &str| oxrdf::NamedNode::new(format!("http://www.w3.org/2001/XMLSchema#{t}")).unwrap();
    let terms = [
        typed(format!("{zeros}7"), xsd("integer").as_ref()),
        typed(format!("{zeros}9007199254740993"), xsd("integer").as_ref()),
        typed(format!("7.{zeros}"), xsd("decimal").as_ref()),
        typed(format!("7.{zeros}1"), xsd("decimal").as_ref()),
        typed(format!("{zeros}7"), xsd("double").as_ref()),
        typed(format!("{zeros}x"), xsd("integer").as_ref()),
        typed(format!("2024-01-01T00:00:00.{zeros}Z"), xsd("dateTime").as_ref()),
        typed(zeros.clone(), xsd("boolean").as_ref()),
        typed(zeros.clone(), oxrdf::NamedNodeRef::new_unchecked("urn:t")),
        Literal::new_simple_literal(&zeros).into(),
        Literal::new_language_tagged_literal_unchecked(&zeros, "en").into(),
        oxrdf::NamedNode::new_unchecked(format!("urn:{zeros}")).into(),
    ];
    let shorts = [
        "7", "9007199254740993", "9007199254740992", "7.0", "7e0", "'7'", "'x'", "'x'@en", "<urn:x>", "true",
        "'2024-01-01T00:00:00Z'^^<http://www.w3.org/2001/XMLSchema#dateTime>",
    ];
    let g = graph();
    let none = Bindings::unsorted(Vec::new(), Vec::new());
    let v = oxrdf::Variable::new("a").unwrap();
    for term in &terms {
        let mut local = LocalVocab::default();
        local.correlation.insert(v.clone(), std::sync::Arc::new(term.clone()));
        for short in shorts {
            for e in ["?a = S", "S = ?a", "?a < S", "?a >= S", "S > ?a", "sameTerm(?a, S)", "?a + S > 8", "-?a < S", "?a IN (S)", "?a = ?a", "STR(?a) > STR(S)", "?a || S"] {
                let q = e.replace('S', short).replace(&format!("{short}TR"), "STR");
                let expr = filter_expression(&q);
                let shared = compile_expr(&expr, &none, &local);
                let constant = share_nothing(&shared);
                let value = |e| format!("{:?}", eval_compiled(&g, &local, &none, &[], e).map(|v| value_key(&v)));
                assert_eq!(value(&shared), value(&constant), "{q} {term:.40}");
            }
        }
    }
}

/// Replaces each captured term by the constant it stands for.
fn share_nothing(e: &CompiledExpr) -> CompiledExpr {
    use CompiledExpr as C;
    let both = |a: &C, b: &C| (Box::new(share_nothing(a)), Box::new(share_nothing(b)));
    macro_rules! binary {
        ($($kind:ident)*) => { match e {
            C::Captured(term) => match &**term {
                Term::Literal(l) => compiled_literal(l),
                Term::NamedNode(n) => C::NamedNode(n.clone()),
                _ => e.clone(),
            },
            $(C::$kind(a, b) => { let (a, b) = both(a, b); C::$kind(a, b) })*
            C::Not(a) => C::Not(Box::new(share_nothing(a))),
            C::UnaryMinus(a) => C::UnaryMinus(Box::new(share_nothing(a))),
            C::In(a, list) => C::In(Box::new(share_nothing(a)), list.iter().map(share_nothing).collect()),
            C::FunctionCall(f, list) => C::FunctionCall(f.clone(), list.iter().map(share_nothing).collect()),
            _ => e.clone(),
        } };
    }
    binary!(Equal SameTerm Greater GreaterOrEqual Less LessOrEqual Add Or And)
}

/// One row over long strings can take longer than thousands of short rows, so a limit that is
/// reached inside its expression stops the query there.
#[test]
fn a_long_text_stops_the_query_within_a_row() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    let x = "ab".repeat(1 << 19);
    let digits = "1".repeat(1 << 20);
    let row = |s: &str| {
        format!(
            "<urn:{s}> <urn:x> '{x}' ; <urn:y> '{x}{s}' ; <urn:d> {digits}.5 ; <urn:e> {digits}.{} .",
            if s == "a" { "50" } else { "500" },
        )
    };
    // One row is evaluated by the expression tree, two by the flat program where it applies.
    for data in [row("a"), row("a") + &row("b")] {
        let g = Graph::load_str(&data, "turtle").unwrap();
        for long in [
            "STRLEN(?x) > 0",
            "STRLEN(STR(?x)) > 0",
            "STRLEN(UCASE(?x)) > 0",
            "STRLEN(CONCAT(?x, '-')) > 0",
            "STRLEN(STRAFTER(?x, 'a')) > 0",
            "!CONTAINS(?x, 'c')",
            "STRSTARTS(?x, 'a')",
            "!isNumeric(?x)",
            "!sameTerm(?x, ?y)",
            "?x != ?y",
            "?x < ?y",
            "?x NOT IN ('b', ?y)",
            "COALESCE(STRLEN(CONCAT(?x, 'c')), 1) > 0",
            "?d = ?e",
            "?d >= ?e",
            "?d NOT IN (1, 2, 3)",
            "?d + 1 = ?e + 1",
            "abs(?d) > 0",
            #[cfg(feature = "regex")]
            "REGEX(?x, 'a')",
            #[cfg(feature = "regex")]
            "STRLEN(REPLACE(?x, 'a', 'c')) > 0",
            #[cfg(feature = "regex")]
            "STRLEN(REPLACE(?x, '(a)', '$1')) > 0",
        ] {
            let q = format!(
                "SELECT ?s {{ ?s <urn:x> ?x ; <urn:y> ?y ; <urn:d> ?d ; <urn:e> ?e \
                 FILTER(<urn:f>() && (({long}) || true) && <urn:f>()) }}"
            );
            let calls = |cancel: bool| {
                let flag = Arc::new(AtomicBool::new(false));
                let calls = Arc::new(AtomicUsize::new(0));
                let mut fns = crate::FunctionRegistry::new();
                let (seen, raised) = (calls.clone(), flag.clone());
                fns.register("urn:f", move |_: &[Term]| {
                    seen.fetch_add(1, Ordering::Relaxed);
                    raised.store(cancel, Ordering::Relaxed);
                    Ok(Term::Literal(true.into()))
                });
                let result = crate::with_functions(&fns, || run(&g, &q, &QueryBudget::cancelled_by(flag)));
                (result.map(|r| r.rows.len()), calls.load(Ordering::Relaxed))
            };
            let rows = g.len() / 4;
            assert_eq!(calls(false), (Ok(rows), 2 * rows), "{long}");
            let cancelled = QueryFailure::Budget(BudgetExceeded::Cancelled);
            assert_eq!(calls(true), (Err(cancelled), 1), "{long}");
        }
    }
}

/// REPLACE looks at the limits between the matches in a long text.
#[cfg(feature = "regex")]
#[test]
fn a_long_replacement_stops_between_matches() {
    let strings = ComputedStrings::default();
    let text = "ab".repeat(1 << 20);
    for (pattern, replacement) in [("a", "c"), ("(a)", "$1$1")] {
        let re = regex::Regex::new(pattern).unwrap();
        let expected = re.replace_all(&text, replacement);
        assert_eq!(replace_all(&strings, &re, &text, replacement).as_deref(), Ok(&*expected));
        let cancelled = QueryBudget::cancelled_by(std::sync::Arc::new(true.into()));
        let stopped = budget::with_budget(&cancelled, || replace_all(&strings, &re, &text, replacement));
        assert_eq!(stopped, Err("query budget exceeded (cancelled)".into()));
    }
}

/// The templates of an update are bounded like that of a CONSTRUCT, on every way to apply one.
#[test]
fn an_update_template_is_counted_for_every_quad() {
    use crate::update::{update, update_in_place_capturing, where_update_effects};

    const REFUSED: &str = "query budget exceeded (max-bytes)";
    let long = "k".repeat(11 * 1024);
    let data = (0..40)
        .map(|i| format!("<urn:s{i}> <urn:p> {i} ; <urn:name> '{i}{long}' ; <urn:g> <urn:{long}{i}> ."))
        .collect::<String>();
    let g = Graph::load_str(&data, "turtle").unwrap();
    let unlimited = QueryBudget::unlimited();
    let check = |sparql: &str, budget: &QueryBudget| -> Result<(), String> {
        let results = [
            // The first way takes no limits of its own.
            budget.max_bytes.is_none().then(|| update(&g, sparql).map(drop)),
            Some(update_in_place_capturing(&mut g.fork(), sparql, budget).map(drop)),
            Some({
                let parsed = spargebra::SparqlParser::new().parse_update(sparql).unwrap();
                where_update_effects(&g, &parsed, None, budget).map(drop)
            }),
        ];
        let results: Vec<_> = results.into_iter().flatten().collect();
        assert!(results.iter().all(|r| *r == results[0]), "{sparql}: {results:?}");
        results[0].clone()
    };
    for update in [
        format!("INSERT {{ ?s <urn:q> '{long}' }} WHERE {{ ?s <urn:p> ?o }}"),
        format!("INSERT {{ ?s <urn:{long}> ?o }} WHERE {{ ?s <urn:p> ?o }}"),
        format!("INSERT {{ GRAPH <urn:{long}> {{ ?s <urn:q> ?o }} }} WHERE {{ ?s <urn:p> ?o }}"),
        "INSERT { ?s <urn:q> ?n . ?s <urn:r> ?n } WHERE { ?s <urn:name> ?n }".into(),
        "INSERT { GRAPH ?n { ?s <urn:q> ?n } } WHERE { ?s <urn:g> ?n }".into(),
        format!("DELETE {{ ?s <urn:p> '{long}' }} WHERE {{ ?s <urn:p> ?o }}"),
        format!("DELETE {{ GRAPH <urn:{long}> {{ ?s <urn:p> ?o }} }} WHERE {{ ?s <urn:p> ?o }}"),
        "DELETE { ?s <urn:p> ?n . ?s <urn:q> ?n } WHERE { ?s <urn:name> ?n }".into(),
    ] {
        let bounded = |max| with_bound(max, || check(&update, &unlimited));
        assert_eq!(bounded(300 * 1024), Err(REFUSED.into()), "{:.80}", update);
        assert_eq!(bounded(1 << 20), Ok(()), "{:.80}", update);
        assert_eq!(check(&update, &capped(300 * 1024)), Err(REFUSED.into()), "{:.80}", update);
    }
    // An update that renames a property or moves its values repeats no string.
    let rename = "DELETE { ?s <urn:name> ?n } INSERT { ?s <urn:label> ?n } WHERE { ?s <urn:name> ?n }";
    let moved = "DELETE { ?s <urn:name> ?n } INSERT { GRAPH <urn:h> { ?s <urn:name> ?n } } WHERE { ?s <urn:name> ?n }";
    for update in [rename, moved] {
        assert_eq!(with_bound(16 * 1024, || check(update, &unlimited)), Ok(()), "{update}");
    }
    // An explicit row limit holds for what is deleted and for what is inserted.
    let rows = |max_rows| QueryBudget { max_rows: Some(max_rows), ..QueryBudget::unlimited() };
    let two = "DELETE { ?s <urn:p> ?o } INSERT { ?s <urn:q> ?o . ?s <urn:r> ?o } WHERE { ?s <urn:p> ?o }";
    let check = |max| update_in_place_capturing(&mut g.fork(), two, &rows(max)).map(drop);
    assert_eq!(check(80), Ok(()));
    assert_eq!(check(79), Err("query budget exceeded (max-rows)".into()));
}
