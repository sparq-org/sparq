#![cfg(feature = "paths")]

use oxrdf::Term;
use sparq_core::Graph;
use sparq_engine::{explain_paths, query, query_paths};

const PATHS: &str = "PREFIX ex: <http://ex/> PATHS SHORTEST START ?s = ex:a END ?e = ex:d VIA ex:p";

// Inner PATHS patterns use the REC-only extension contract.
#[test]
fn paths_refuses_unimplemented_version_announcements() {
    let graph = diamond();
    let baseline = query_paths(&graph, PATHS).unwrap();
    assert_eq!(query_paths(&graph, &format!("VERSION '1.1' {PATHS}")).unwrap().rows, baseline.rows);
    for label in ["1.2", "1.2-basic", "unknown"] {
        assert!(query_paths(&graph, &format!("VERSION '{label}' {PATHS}")).is_err());
    }
}

fn diamond() -> Graph {
    Graph::load_str(
        "@prefix ex: <http://ex/> . ex:a ex:p ex:b, ex:c . ex:b ex:p ex:d . ex:c ex:p ex:d .",
        "turtle",
    )
    .unwrap()
}

fn lexical(term: &Option<Term>) -> String {
    term.as_ref().unwrap().to_string()
}

#[test]
fn shortest_diamond_returns_exact_row_per_hop_bindings() {
    let result = query_paths(&diamond(), PATHS).unwrap();
    assert_eq!(
        result.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>(),
        ["s", "e", "pathIndex", "hopIndex", "node", "edge"]
    );
    let rows = result
        .rows
        .iter()
        .map(|row| row.iter().map(lexical).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        vec![
            vec![
                "<http://ex/a>",
                "<http://ex/d>",
                "\"0\"^^<http://www.w3.org/2001/XMLSchema#integer>",
                "\"0\"^^<http://www.w3.org/2001/XMLSchema#integer>",
                "<http://ex/b>",
                "<http://ex/p>"
            ],
            vec![
                "<http://ex/a>",
                "<http://ex/d>",
                "\"0\"^^<http://www.w3.org/2001/XMLSchema#integer>",
                "\"1\"^^<http://www.w3.org/2001/XMLSchema#integer>",
                "<http://ex/d>",
                "<http://ex/p>"
            ],
            vec![
                "<http://ex/a>",
                "<http://ex/d>",
                "\"1\"^^<http://www.w3.org/2001/XMLSchema#integer>",
                "\"0\"^^<http://www.w3.org/2001/XMLSchema#integer>",
                "<http://ex/c>",
                "<http://ex/p>"
            ],
            vec![
                "<http://ex/a>",
                "<http://ex/d>",
                "\"1\"^^<http://www.w3.org/2001/XMLSchema#integer>",
                "\"1\"^^<http://www.w3.org/2001/XMLSchema#integer>",
                "<http://ex/d>",
                "<http://ex/p>"
            ],
        ]
    );
}

#[test]
fn standard_surface_still_rejects_paths() {
    assert!(query(&diamond(), PATHS).is_err());
}

#[test]
fn malformed_paths_are_loud() {
    assert!(query_paths(&diamond(), "PATHS SHORTEST START ?s END ?e")
        .unwrap_err()
        .contains("VIA"));
    assert_eq!(
        query_paths(&diamond(), "PATHS ALL START ?s END ?e VIA <http://ex/p>").unwrap_err(),
        "PATHS ALL requires MAX LENGTH"
    );
}

#[test]
fn explain_contains_typed_paths_operator() {
    assert_eq!(
        explain_paths(&diamond(), PATHS).unwrap(),
        "Paths mode=shortest cyclic=false start=<http://ex/a> end=<http://ex/d> via=<http://ex/p> maxLength=none"
    );
}

/// #3994 — the START/END restriction is part of the rendered plan, so two plans that
/// differ only there no longer explain identically.
#[test]
fn explain_renders_endpoint_restrictions() {
    let g = diamond();
    assert_eq!(
        explain_paths(&g, "PATHS ALL START ?s END ?e VIA <http://ex/p> MAX LENGTH 2").unwrap(),
        "Paths mode=all cyclic=false start=none end=none via=<http://ex/p> maxLength=2"
    );
    let pattern = explain_paths(
        &g,
        "PREFIX ex: <http://ex/> PATHS SHORTEST START ?s = { ?s ex:p ex:b } END ?e = ex:d VIA ex:p",
    )
    .unwrap();
    assert!(pattern.contains(" end=<http://ex/d> "), "{pattern}");
    assert!(pattern.contains(" start=?s { ") && !pattern.contains("start=none"), "{pattern}");
    // The same pattern selecting its object instead must render differently.
    let object = explain_paths(
        &g,
        "PREFIX ex: <http://ex/> PATHS SHORTEST START ?x = { ?s ex:p ?x } END ?e = ex:d VIA ex:p",
    )
    .unwrap();
    let subject = explain_paths(
        &g,
        "PREFIX ex: <http://ex/> PATHS SHORTEST START ?s = { ?s ex:p ?x } END ?e = ex:d VIA ex:p",
    )
    .unwrap();
    assert!(object.contains(" start=?x { "), "{object}");
    assert!(subject.contains(" start=?s { "), "{subject}");
}

#[test]
fn shortest_paths_keep_to_the_maximum_length() {
    for (most, rows) in [(0, 0), (1, 0), (2, 4), (3, 4)] {
        assert_eq!(
            query_paths(&diamond(), &format!("{PATHS} MAX LENGTH {most}"))
                .unwrap()
                .len(),
            rows,
            "{most}"
        );
    }
}

#[test]
fn via_takes_one_iri_or_a_pattern() {
    for path in [
        "^ex:p",
        "ex:p/ex:p",
        "ex:p|ex:q",
        "ex:p+",
        "ex:p?",
        "!ex:p",
        "?p",
    ] {
        let error = query_paths(
            &diamond(),
            &PATHS.replace("VIA ex:p", &format!("VIA {path}")),
        )
        .unwrap_err();
        assert!(
            error.contains(&format!("{{ ?from {path} ?to }}")),
            "{path}: {error}"
        );
        assert!(query_paths(&diamond(), &PATHS.replace("= ex:a", &format!("= {path}"))).is_err());
    }
    let back = "PREFIX ex: <http://ex/> PATHS SHORTEST START ?s = ex:d END ?e = ex:a VIA { ?from ^ex:p ?to }";
    assert_eq!(query_paths(&diamond(), back).unwrap().len(), 4);
}

#[test]
fn every_column_has_its_own_name() {
    let columns = |text: &str| {
        let result = query_paths(&diamond(), text)?;
        assert!(result.rows.iter().all(|row| row.len() == result.vars.len()));
        Ok::<_, String>(
            result
                .vars
                .iter()
                .map(|v| v.as_str().to_owned())
                .collect::<Vec<_>>(),
        )
    };
    assert!(columns("PATHS SHORTEST START ?s END ?s VIA <http://ex/p>")
        .unwrap_err()
        .contains("?s"));
    assert!(
        columns("PATHS SHORTEST START ?node END ?e VIA <http://ex/p>")
            .unwrap_err()
            .contains("?node")
    );
    assert_eq!(
        columns(
            "PATHS SHORTEST CYCLIC START ?s END ?s VIA { ?from <http://ex/p>|^<http://ex/p> ?to }"
        )
        .unwrap(),
        ["s", "pathIndex", "hopIndex", "node", "edge"]
    );
}
