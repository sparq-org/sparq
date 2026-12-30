//! Charge each node touched by the printer and by its tree walks, including
//! visits to a node already seen. Start after parsing, stop before reparsing.
use crate::Query;
use std::cell::Cell;

thread_local! {
    pub(super) static VISITS: Cell<usize> = const { Cell::new(0) };
}

fn visits(q: &Query) -> usize {
    VISITS.set(0);
    let printed = q.to_string();
    let count = VISITS.get();
    printed.parse::<Query>().unwrap();
    count
}

fn assert_doubles(case: &str, small: usize, large: usize) {
    // Allow for a fixed SELECT wrapper and the change to compact output.
    assert!(
        small > 0 && (17 * small..=23 * small).contains(&(10 * large)),
        "{case}: {small} -> {large} visits"
    );
}

fn nested(projection: &str, sibling: &str, operator: &str, width: usize, depth: usize) -> Query {
    let level = format!("{} {operator} {{", sibling.repeat(width));
    let body = level.repeat(depth);
    let close = "}".repeat(depth);
    format!("SELECT {projection} {{ {body} ?s ?p ?o {close} }}")
        .parse()
        .unwrap()
}

// The unoptimized parser needs extra stack for nested EXISTS.
fn with_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn group_visits_scale_with_width_and_depth() {
    with_stack(|| {
        for projection in ["?s", "(SUM(?s) AS ?q)"] {
            // Each projection's alias check enters EXISTS. The walk
            // should stop at the next Project, even in an aggregate query.
            let subqueries = |n| {
                let open = format!("SELECT {projection} (EXISTS {{ ").repeat(n);
                let close = "} AS ?found) { ?s ?p ?o } ".repeat(n);
                let text = format!("ASK {{ {open}?s ?p ?o {close} }}");
                visits(&text.parse().unwrap())
            };
            assert_doubles(projection, subqueries(24), subqueries(48));

            for (sibling, operator) in [
                ("GRAPH ?g{}", "MINUS"),
                ("VALUES ?x {1}", "OPTIONAL"),
                ("GRAPH ?g{}", "GRAPH ?g"),
                ("VALUES ?x {1}", ""),
                ("GRAPH ?g{}", "FILTER EXISTS"),
                ("GRAPH ?g{}", "FILTER(BOUND(?s)) MINUS"),
                ("GRAPH ?g{}", "FILTER(BOUND(?s)) OPTIONAL"),
                ("{ ?s <urn:p>* ?o }", "MINUS"),
            ] {
                let count = |w, d| visits(&nested(projection, sibling, operator, w, d));
                let name = format!("{projection} {sibling} {operator}");
                assert_doubles(&format!("{name} wide"), count(96, 1), count(192, 1));
                assert_doubles(&format!("{name} deep"), count(1, 24), count(1, 48));
                let both = count(32, 24);
                assert_doubles(&format!("{name} wider"), both, count(64, 24));
                assert_doubles(&format!("{name} deeper"), both, count(32, 48));
            }
        }
    });
}

// Force compact output with a flat arithmetic expression. A right-associated
// chain fails the pairing check only after walking down the entire right side.
#[test]
fn skewed_chain_visits_scale_with_length() {
    with_stack(|| {
        let count = |n| {
            let arithmetic = "?s + ".repeat(3 * n);
            let paths = "<urn:p>|(".repeat(n);
            let logical = "?s || (".repeat(n);
            let close = ")".repeat(n);
            let text = format!(
                "SELECT ({logical}?s{close} AS ?x) WHERE {{ ?s {paths}<urn:p>{close} ?o }} ORDER BY ({arithmetic}?s)"
            );
            visits(&text.parse().unwrap())
        };
        assert_doubles("right chains", count(48), count(96));
    });
}

#[test]
fn nested_group_visits_scale_with_depth() {
    use super::GraphPattern;
    use crate::term::Variable;
    with_stack(|| {
        let count = |n| {
            // A bare Group has its own fallback SELECT. Its WHERE used to
            // start a fresh walk for the depth of the whole remaining tree.
            let mut pattern = GraphPattern::default();
            for _ in 0..n {
                pattern = GraphPattern::Group {
                    inner: Box::new(pattern),
                    variables: vec![Variable::new("s").unwrap()],
                    aggregates: vec![],
                };
            }
            visits(&Query::Select {
                dataset: None,
                pattern,
                base_iri: None,
            })
        };
        assert_doubles("bare GROUP", count(24), count(48));
    });
}
