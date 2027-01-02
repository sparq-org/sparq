//! Some operators keep long computed strings without copying them. That is a memory
//! property, so it is measured, by the peak resident size that Linux records. The test has
//! its own binary and one test function, so nothing else is measured.
#![cfg(target_os = "linux")]

use sparq_core::Graph;

const MIB: usize = 1 << 20;

/// The most memory that this process has had resident so far.
fn peak() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse::<usize>().unwrap() * 1024
}

fn answer(graph: &Graph, query: &str) -> String {
    let result = sparq_engine::query(graph, query).unwrap();
    let Some(oxrdf::Term::Literal(value)) = &result.rows[0][0] else { panic!("{query:.60}") };
    value.value().to_string()
}

#[test]
fn kept_strings_are_not_copied() {
    let graph = Graph::load_str("<urn:s> <urn:p> 1 .", "turtle").unwrap();
    let start = peak();

    // An outer string of 4 MiB seen through 24 nested EXISTS.
    let outer = "x".repeat(4 * MIB);
    let mut body = "?s ?p ?o FILTER(STRLEN(?a) > 5)".to_string();
    for _ in 0..24 {
        body = format!("?s ?p ?o FILTER EXISTS {{ {body} }}");
    }
    assert_eq!(answer(&graph, &format!("SELECT (COUNT(*) AS ?n) {{ BIND('{outer}' AS ?a) {body} }}")), "1");
    let nested = peak() - start;
    assert!(nested < 80 * MIB, "EXISTS held {} MiB", nested / MIB);

    // DISTINCT members: 32 of 1 MiB, whose escaped form would take six times as much.
    let half = "\\u0001".repeat(MIB / 2);
    let values = (0..32).map(|i| i.to_string()).collect::<Vec<_>>().join(" ");
    let query = format!(
        "SELECT (COUNT(DISTINCT CONCAT(?x, ?x, STR(?i))) AS ?n) {{ BIND('{half}' AS ?x) VALUES ?i {{ {values} }} }}"
    );
    assert_eq!(answer(&graph, &query), "32");
    let distinct = peak() - start;
    assert!(distinct < 120 * MIB, "DISTINCT held {} MiB", distinct / MIB);
}
