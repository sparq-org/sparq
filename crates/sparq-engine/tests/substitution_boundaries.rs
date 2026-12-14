// Manual SPARQL 1.1 oracles for optimizer scope boundaries.
use sparq_core::Graph;
use sparq_engine::{query, sip_testing};

fn run(graph: &Graph, text: &str, enabled: bool) -> Vec<Vec<String>> {
    let previous = sip_testing::set_enabled(enabled);
    let result = query(graph, &format!("PREFIX ex:<http://ex/> {text}"));
    sip_testing::set_enabled(previous);
    let mut rows: Vec<_> = result
        .unwrap()
        .rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|term| term.map_or("UNBOUND".into(), |term| term.to_string()))
                .collect()
        })
        .collect();
    rows.sort();
    rows
}

#[test]
fn scope_binders_filters_and_modifiers_keep_their_bottom_up_meaning() {
    let graph = Graph::load_str(
        "@prefix ex:<http://ex/> . ex:a ex:p 1; ex:q 3 . ex:b ex:p 2 . ex:z ex:marker true .",
        "turtle",
    )
    .unwrap();
    let integer = |x| format!("\"{x}\"^^<http://www.w3.org/2001/XMLSchema#integer>");
    let ab = vec![
        vec!["<http://ex/a>".into(), "UNBOUND".into()],
        vec!["<http://ex/b>".into(), "UNBOUND".into()],
    ];
    let cases = [
        (
            "filter sibling-only reference",
            "SELECT ?s {VALUES ?x {ex:z} {?x ex:marker true . {?s ex:p ?m FILTER(?x=ex:z)}}}",
            vec![],
        ),
        (
            "BOUND sibling-only reference",
            "SELECT ?s {VALUES ?x {ex:z} {?x ex:marker true . {?s ex:p ?m FILTER(BOUND(?x))}}}",
            vec![],
        ),
        (
            "BIND sibling-only reference",
            "SELECT ?s ?copy {VALUES ?x {ex:z} {?x ex:marker true . {?s ex:p ?m BIND(?x AS ?copy)}}}",
            ab.clone(),
        ),
        (
            "OPTIONAL sibling-only condition",
            "SELECT ?s ?o {VALUES ?x {ex:z} {?x ex:marker true . {?s ex:p ?m OPTIONAL {?s ex:q ?o FILTER(?x=ex:z)}}}}",
            ab,
        ),
        (
            "subquery hidden variable",
            "SELECT ?m {VALUES ?x {ex:z} {?x ex:marker true . {SELECT ?m WHERE {?x ex:p ?m}}}}",
            vec![vec![integer(1)], vec![integer(2)]],
        ),
        (
            "subquery ORDER LIMIT",
            "SELECT ?m {VALUES ?x {ex:z} {?x ex:marker true . {SELECT ?m WHERE {?x ex:p ?m} ORDER BY ?m LIMIT 1}}}",
            vec![vec![integer(1)]],
        ),
        (
            "subquery DISTINCT",
            "SELECT ?m {VALUES ?x {ex:z} {?x ex:marker true . {SELECT DISTINCT ?m WHERE {?x ex:p ?m}}}}",
            vec![vec![integer(1)], vec![integer(2)]],
        ),
        (
            "subquery aggregate",
            "SELECT ?n {VALUES ?x {ex:z} {?x ex:marker true . {SELECT (COUNT(*) AS ?n) WHERE {?x ex:p ?m}}}}",
            vec![vec![integer(2)]],
        ),
        (
            "VALUES binder",
            "SELECT ?y {VALUES ?x {ex:z} {?x ex:marker true . VALUES ?y {ex:a ex:a ex:b}}}",
            vec![
                vec!["<http://ex/a>".into()],
                vec!["<http://ex/a>".into()],
                vec!["<http://ex/b>".into()],
            ],
        ),
    ];
    let mut failures = Vec::new();
    for (name, text, expected) in cases {
        for enabled in [false, true] {
            let actual = run(&graph, text, enabled);
            if actual != expected {
                failures.push(format!(
                    "{name}: SIP={enabled}, expected {expected:?}, actual {actual:?}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn positive_bgp_and_nonnullable_path_substitution_still_fires() {
    let graph = Graph::load_str(
        "@prefix ex:<http://ex/> . ex:a ex:p ex:b . ex:b ex:p ex:c .",
        "turtle",
    )
    .unwrap();
    for pattern in ["?s ex:p ?o", "?s ex:p+ ?o"] {
        let text = format!("SELECT ?s ?o {{VALUES ?s {{ex:a ex:a}} {pattern}}}");
        let expected = run(&graph, &text, false);
        sip_testing::reset_stats();
        assert_eq!(run(&graph, &text, true), expected);
        let (fired, _, bindings) = sip_testing::stats();
        assert!(
            fired && bindings > 0,
            "positive optimization must still execute: {pattern}"
        );
    }
}

// Triple-term variable decomposition is a BGP facility. SIP cannot
// turn an unsupported variable-carrying path endpoint into a supported constant.
#[test]
fn triple_term_path_endpoints_keep_the_cold_evaluator_error() {
    let graph = Graph::load_str("@prefix ex:<http://ex/> . ex:a ex:p ex:b .", "turtle").unwrap();
    for path in ["ex:q*", "ex:q?", "ex:q+"] {
        let text = format!(
            "PREFIX ex:<http://ex/> SELECT ?x WHERE {{ VALUES ?x {{ex:a}} {{?x ex:p ?m . ?o {path} <<( ?x ex:p ex:b )>> }} }}"
        );
        let previous = sip_testing::set_enabled(false);
        let cold = query(&graph, &text);
        sip_testing::set_enabled(true);
        let optimized = query(&graph, &text);
        sip_testing::set_enabled(previous);
        assert!(
            cold.is_err(),
            "the cold evaluator rejects variables in this path endpoint: {path}"
        );
        assert_eq!(
            optimized.err(),
            cold.err(),
            "SIP must preserve rejection: {path}"
        );
    }
}

fn issuer_dataset() -> Graph {
    Graph::load_dataset(
        "<urn:g> <urn:verifiedIssuer> <urn:issuer> <urn:issuers> .\n\
         <urn:a> <urn:p> <urn:issuer> .",
        "nquads",
    )
    .unwrap()
}

fn assert_ask(graph: &Graph, query: &str, expected: bool) {
    assert_eq!(sparq_engine::ask(graph, query), Ok(expected), "{query}");
    let result = sparq_engine::query_json(graph, query).unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["boolean"], expected, "{query}");
}

#[test]
fn distinct_exists_preserves_hidden_bound_reads_with_or_without_a_slice() {
    let graph = issuer_dataset();
    for (value, bound) in [("<urn:issuer>", true), ("UNDEF", false)] {
        for modifier in ["DISTINCT", ""] {
            for slice in ["", "OFFSET 0", "LIMIT 1"] {
                for (test, expected) in [("EXISTS", bound), ("NOT EXISTS", !bound)] {
                    let query = format!(
                        "ASK {{ VALUES (?s ?i) {{ (<urn:a> {value}) }}
                         FILTER {test} {{ {{ SELECT {modifier} ?s WHERE {{
                             ?s <urn:p> ?x FILTER(BOUND(?i))
                         }} {slice} }} }} }}"
                    );
                    assert_ask(&graph, &query, expected);
                }
            }
        }
    }
}

#[test]
fn exists_carries_captures_into_subqueries_and_both_optional_operands() {
    let graph = issuer_dataset();
    let scan = "GRAPH <urn:issuers> { ?g <urn:verifiedIssuer> ?i }";
    let optional = "GRAPH <urn:issuers> { OPTIONAL { ?g <urn:verifiedIssuer> ?i } }";
    let minus = "?s <urn:p> ?x MINUS { ?s <urn:p> ?i }";
    let projected = format!("{{ SELECT ?g WHERE {{ {scan} }} }}");
    let scan_with_filter =
        "GRAPH <urn:issuers> { ?g <urn:verifiedIssuer> ?issuer } FILTER(?issuer = ?i)";
    for (body, other, issuer) in [
        (projected.clone(), false, true),
        (
            format!("{{ SELECT ?g ?i WHERE {{ {scan} }} }}"),
            false,
            true,
        ),
        (
            format!("{{ SELECT ?g WHERE {{ {scan} }} LIMIT 1 }}"),
            false,
            true,
        ),
        (
            "GRAPH <urn:issuers> { { SELECT DISTINCT ?g WHERE { ?g <urn:verifiedIssuer> ?i } } }"
                .into(),
            false,
            true,
        ),
        (
            format!("{{ SELECT ?g WHERE {{ {scan_with_filter} }} }}"),
            false,
            true,
        ),
        (optional.into(), true, true),
        (
            format!("{{ SELECT ?g WHERE {{ {optional} FILTER(BOUND(?g)) }} }}"),
            false,
            true,
        ),
        (
            format!("OPTIONAL {{ {{ SELECT ?g ?i WHERE {{ {scan} }} }} }}"),
            true,
            true,
        ),
        (format!("OPTIONAL {{ {scan_with_filter} }}"), true, true),
        (
            format!("{scan} OPTIONAL {{ VALUES ?x {{ 1 }} }}"),
            false,
            true,
        ),
        (
            "OPTIONAL { VALUES (?i ?g) { (<urn:issuer> <urn:g>) } } FILTER(BOUND(?g))".into(),
            false,
            true,
        ),
        (
            format!("{{ SELECT ?g WHERE {{ {scan} MINUS {{ {scan} }} }} }}"),
            false,
            false,
        ),
        // Project or OPTIONAL occurs only inside an expression following MINUS.
        (
            format!("{minus} FILTER NOT EXISTS {{ {projected} }}"),
            true,
            false,
        ),
        (
            format!("{minus} FILTER EXISTS {{ {optional} }}"),
            true,
            false,
        ),
        (
            format!("{minus} BIND(NOT EXISTS {{ {projected} }} AS ?ok) FILTER(?ok)"),
            true,
            false,
        ),
        // The nested MINUS shares ?g, so only a compatible issuer can remove it.
        (
            format!(
                "{{ SELECT ?s WHERE {{ ?s <urn:p> ?o FILTER EXISTS {{
                GRAPH <urn:issuers> {{ ?g <urn:verifiedIssuer> ?o }} MINUS {{ {scan} }}
            }} }} }}"
            ),
            true,
            false,
        ),
        // Substituting ?i leaves disjoint ?x and ?c domains.
        (
            "OPTIONAL { ?g <urn:p> ?i } FILTER EXISTS {
                ?x <urn:p> ?i MINUS { GRAPH <urn:issuers> { ?c <urn:verifiedIssuer> ?i } }
            }"
            .into(),
            false,
            true,
        ),
    ] {
        for (value, matches) in [("urn:other", other), ("urn:issuer", issuer)] {
            for (exists, expected) in [("EXISTS", matches), ("NOT EXISTS", !matches)] {
                let query =
                    format!("ASK {{ VALUES ?i {{ <{value}> }} FILTER {exists} {{ {body} }} }}");
                assert_ask(&graph, &query, expected);
            }
        }
    }
    let query = format!(
        "ASK {{ VALUES ?i {{ UNDEF }} FILTER EXISTS {{ {{ SELECT ?g WHERE {{ {scan} }} }} }} }}"
    );
    assert_ask(&graph, &query, true);
}

#[test]
fn nested_minus_captures_local_bindings_when_outer_cells_are_unbound() {
    let graph = issuer_dataset();
    let test = "FILTER EXISTS {
        GRAPH <urn:issuers> { ?g <urn:verifiedIssuer> ?i }
        MINUS { ?a <urn:p> ?i }
    }";
    for body in [
        format!("{{ SELECT ?s WHERE {{ ?s <urn:p> ?i {test} }} }}"),
        format!("OPTIONAL {{ ?s <urn:p> ?i }} {test}"),
        // GRAPH switches dictionaries between the projection and nested test.
        "{ SELECT ?s WHERE { GRAPH <urn:issuers> {
            ?s <urn:verifiedIssuer> ?i
            FILTER EXISTS {
                GRAPH <urn:issuers> { ?g <urn:verifiedIssuer> ?i }
                MINUS { ?a <urn:verifiedIssuer> ?i }
            }
        } } }"
            .into(),
    ] {
        for (outer, positive, negative) in [
            ("VALUES ?i { UNDEF }", true, false),
            ("VALUES ?i { <urn:other> UNDEF }", true, true),
            ("OPTIONAL { ?s1 <urn:missing> ?i }", true, false),
            ("VALUES ?i { <urn:other> }", false, true),
            ("VALUES ?i { <urn:issuer> }", true, false),
        ] {
            for (op, expected) in [("EXISTS", positive), ("NOT EXISTS", negative)] {
                let query = format!("ASK {{ {outer} FILTER {op} {{ {body} }} }}");
                assert_ask(&graph, &query, expected);
            }
        }
    }
}

#[test]
fn exists_subquery_capture_reaches_the_graph_selector_and_path_endpoints() {
    let graph = Graph::load_dataset("<urn:g> <urn:p> <urn:o> <urn:present> .", "nquads").unwrap();
    for (query, expected) in [
        ("ASK { VALUES ?g { <urn:present> } FILTER EXISTS { { SELECT ?x { GRAPH ?g { ?x <urn:p> ?o } } } } }", true),
        ("ASK { VALUES ?g { <urn:absent> } FILTER EXISTS { { SELECT ?x { GRAPH ?g { ?x <urn:p> ?o } } } } }", false),
        ("ASK { VALUES ?x { <urn:absent> } FILTER EXISTS { { SELECT ?y { ?x <urn:p>* ?y } } } }", true),
        ("ASK { VALUES ?x { <urn:absent> } FILTER EXISTS { { SELECT DISTINCT ?x { ?x <urn:p>* ?y } } } }", true),
    ] {
        assert_eq!(sparq_engine::ask(&graph, query), Ok(expected), "{query}");
    }
}
