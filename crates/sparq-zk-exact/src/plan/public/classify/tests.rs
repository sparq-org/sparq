use super::*;
use sparq_core::Graph;
use sparq_engine::{query, EbvSemantics};

fn populated() -> Graph {
    Graph::load_dataset(
        "<urn:a> <urn:p> <urn:b> .\n<urn:a> <urn:p> <urn:b> <urn:cred:1> .",
        "nq",
    )
    .unwrap()
}

fn reject(text: &str) {
    negative(text, Err(NO));
}

fn reads(text: &str) {
    negative(text, Ok(None));
}

fn negative(text: &str, expected: Result<Option<ClosedSelectPreview>>) {
    // Invalid syntax would test only the parser.
    SparqlParser::new()
        .with_preserved_path_sequences()
        .parse_query(text)
        .unwrap_or_else(|e| panic!("{text}: {e}"));
    PREPARATIONS.set(0);
    assert_eq!(ClosedSelectPreview::classify(text), expected, "{text}");
    assert_eq!(PREPARATIONS.get(), 0, "{text}");
}

#[test]
fn graph_existence_and_zero_length_paths_are_reads() {
    let wallet = populated();
    for text in [
        "SELECT (1 AS ?x) WHERE { GRAPH <urn:cred:1> {} }",
        "SELECT ?g WHERE { GRAPH ?g {} }",
        "SELECT ?x ?y { VALUES ?x {<urn:a>} ?x <urn:p>* ?y }",
        "SELECT ?x ?y { ?x <urn:p>? ?y }",
        "SELECT ?x { ?x <urn:p> ?y }",
    ] {
        reads(text);
        let empty = query(&Graph::new(), text).unwrap();
        let actual = query(&wallet, text).unwrap();
        assert_ne!(empty.rows, actual.rows, "{text}");
    }
    for text in [
        "SELECT ?x FROM <urn:g> {}",
        "SELECT ?x FROM NAMED <urn:g> {}",
        "SELECT ?x { SERVICE SILENT <urn:endpoint> {} }",
        "SELECT * { SERVICE <urn:s> {} }",
        "SELECT (1 AS ?x) FROM <urn:g> {}",
        "SELECT (1 AS ?x) FROM NAMED <urn:g> {}",
        "SELECT * { <urn:s> <urn:p> ?o }",
        "SELECT * { ?x <urn:p>? ?y }",
        "SELECT ?y { VALUES ?x { <urn:a> } ?x <urn:p>* ?y }",
        "SELECT ?x { VALUES ?x {1} OPTIONAL { VALUES ?y {1} FILTER(EXISTS { ?s ?p ?o }) } }",
        "SELECT DISTINCT ?x { { SELECT ?x { ?x <urn:p>/<urn:q> ?s } } } ORDER BY ?x LIMIT 1",
    ] {
        reads(text);
    }
}

#[test]
fn read_free_but_unsupported_is_separate_from_graph_access() {
    for text in [
        "SELECT (MIN(?x) AS ?m) { { VALUES ?x { 1 1.0 } } UNION { VALUES ?x { 1 } } }",
        "SELECT * { VALUES ?x {1} LATERAL { VALUES ?y {2} } }",
        "SELECT * { VALUES ?x {1} OPTIONAL { VALUES ?y {2} FILTER(?x = ?y) } }",
        "SELECT ?x { VALUES ?x {1} LATERAL { VALUES ?y {2} } }",
        "SELECT ?x { VALUES ?x {1} MINUS { VALUES ?x {2} } }",
        "SELECT ?x { { VALUES ?x {1} } UNION { VALUES ?x {2} } }",
        "SELECT REDUCED ?x { VALUES ?x {1} }",
        "ASK {}",
        "CONSTRUCT {} WHERE {}",
        "DESCRIBE <urn:a>",
    ] {
        reject(text);
    }
}

#[test]
fn expressions_in_every_scope_are_checked() {
    for text in [
        "SELECT (IF(true,1,EXISTS { ?s ?p ?o }) AS ?x) {}",
        "SELECT ?x { VALUES ?x {1} FILTER(true || EXISTS { ?s ?p ?o }) }",
        "SELECT (COUNT(*) AS ?n) {} HAVING (!EXISTS {})",
        "SELECT (COUNT(EXISTS { ?s ?p ?o }) AS ?n) {}",
        "SELECT ?k { VALUES ?x {1} } GROUP BY (EXISTS { ?s ?p ?o } AS ?k)",
        "SELECT ?x { VALUES ?x {1} } ORDER BY (EXISTS {})",
        "SELECT (COALESCE(1,ABS(IF(EXISTS {},1,2))) AS ?x) {}",
        "SELECT (1 IN (1,IF(EXISTS {},1,2)) AS ?x) {}",
    ] {
        reads(text);
    }
    for text in [
        "SELECT (IF(true,1,RAND()) AS ?x) {}",
        "SELECT (COALESCE(1,NOW()) AS ?x) {}",
        "SELECT ?x { BIND(1 IN (1, UUID()) AS ?x) }",
        "SELECT ?x { VALUES ?x {1} } ORDER BY STRUUID()",
        "SELECT (COUNT(*) AS ?n) {} GROUP BY (RAND() AS ?k)",
        "SELECT ?k { VALUES ?x {1} } GROUP BY (NOW() AS ?k)",
        "SELECT (COUNT(*) AS ?n) { VALUES ?x {1} } HAVING (RAND() < 2)",
        "SELECT (<urn:agg>(?x) AS ?a) { VALUES ?x {1} }",
        "SELECT (COUNT(BNODE()) AS ?n) {}",
        "SELECT (SAMPLE(?x) AS ?y) { VALUES ?x {1} }",
        "SELECT (GROUP_CONCAT(?x) AS ?y) { VALUES ?x {1} }",
        "SELECT (<urn:custom>(1) AS ?v) {}",
        "SELECT (ADJUST(1,2) AS ?x) {}",
        "SELECT (IF(true,'a',ADJUST(1,2)) AS ?v) {}",
        "SELECT ?x { VALUES ?x {1} FILTER(true || ADJUST(1,2)) }",
        "SELECT (<http://www.w3.org/2001/XMLSchema#integer>(1,2) AS ?v) {}",
        "SELECT (REGEX('a','a|b') AS ?v) {}",
        "SELECT (SHA256(?s) AS ?x) { VALUES ?s {'abc'} }",
    ] {
        reject(text);
    }
    let Query::Select { pattern, .. } = SparqlParser::new()
        .with_custom_aggregate_function(oxrdf::NamedNode::new("urn:agg").unwrap())
        .parse_query("SELECT (<urn:agg>(?v) AS ?x) { VALUES ?v {1} }")
        .unwrap()
    else {
        unreachable!()
    };
    assert!(reads_nothing(&pattern));
    assert_eq!(admitted_shape(&pattern), Err(NO));
}

#[test]
fn wire_domain_and_prologue_are_checked_before_execution() {
    for text in [
        "VERSION '1.2' SELECT ?x { VALUES ?x { 'a'@ar--rtl 'a'@ar } }",
        "VERSION '1.2' SELECT ('a'@ar--ltr AS ?x) {}",
        "SELECT ?x { VALUES ?x { <<( <urn:s> <urn:p> 1 )>> } }",
        "SELECT (TRIPLE(<urn:s>, <urn:p>, 1) AS ?x) {}",
        "SELECT (STRLANGDIR('a','ar','rtl') AS ?x) {}",
        "VERSION '2.0' SELECT (1 AS ?x) {}",
        "VERSION '1.1' VERSION '1.2' SELECT (1 AS ?x) {}",
        "# x\\u000A VERSION '1.2'\nSELECT (1 AS ?x) {}",
        "# x\\U0000000A VERSION '1.2'\nSELECT (1 AS ?x) {}",
    ] {
        reject(text);
    }
}

#[test]
fn versioned_native_answers_are_independent_of_wallet() {
    let body = "SELECT DISTINCT (REPLACE(?s,'[0-9]','x') AS ?v)
        WHERE { VALUES ?s {'A1' 'A2'} FILTER('x'@en) } ORDER BY ?v";
    for (prologue, labels, count) in [
        ("# VERSION '1.2'\n", vec![], 1),
        ("VERSION '1.1'", vec!["1.1"], 1),
        ("VERSION '1.2'", vec!["1.2"], 0),
        (
            "VERSION '1.2-basic' VERSION '1.2'",
            vec!["1.2-basic", "1.2"],
            0,
        ),
    ] {
        let text = format!("{prologue} {body}");
        let preview = ClosedSelectPreview::classify(&text).unwrap().unwrap();
        assert_eq!(preview.versions, labels);
        assert_eq!(preview.row_bound, 2);
        assert_eq!(preview.descending, Some(false));
        assert_eq!(
            preview.ebv,
            if count == 1 {
                EbvSemantics::Rec2013
            } else {
                EbvSemantics::Draft20260912
            }
        );
        let empty = query(&Graph::new(), &text).unwrap();
        let other = query(&populated(), &text).unwrap();
        assert_eq!(empty.vars, other.vars);
        assert_eq!(empty.rows, other.rows);
        assert_eq!(empty.rows.len(), count);
        if count == 1 {
            assert_eq!(empty.rows[0][0], Some(oxrdf::Literal::from("Ax").into()));
        }
    }
}

#[test]
fn reductions_and_cuts_have_unambiguous_inputs() {
    for f in ["MIN", "MAX"] {
        for forms in [
            "false '0'^^<http://www.w3.org/2001/XMLSchema#boolean>",
            "'0'^^<http://www.w3.org/2001/XMLSchema#boolean> false",
        ] {
            for flags in ["", ",''"] {
                for (modifier, tail) in [
                    ("", ""),
                    ("", "LIMIT 1"),
                    ("REDUCED", ""),
                    ("", "ORDER BY STR(?y)"),
                ] {
                    reject(&format!("SELECT {modifier} (REPLACE('a-b','-','_'{flags}) AS ?y)
                        WHERE {{ VALUES ?s {{ {forms} }} }} HAVING (sameTerm({f}(?s),false)) {tail}"));
                }
            }
        }
    }
    for text in [
        "SELECT ?x { VALUES ?x {2 1} } LIMIT 1",
        "SELECT ?x { VALUES ?x {'ab' 'cd'} } ORDER BY STRLEN(?x) LIMIT 1",
        "SELECT ?x { VALUES ?a {1 2 3} BIND(?a * 0 AS ?x) } ORDER BY ?x LIMIT 1",
        "SELECT (SUM(?x) AS ?s) { { SELECT ?x { VALUES ?x {3 1 2} } ORDER BY ?x LIMIT 2 } }",
        "SELECT ?x { VALUES ?x {1 1.0} FILTER(false) } ORDER BY ?x LIMIT 1",
        "SELECT (SUM(?x) AS ?s) { VALUES ?x { 1.0e308 1.0e308 -1.0e308 } }",
        "SELECT (AVG(?x) AS ?s) { VALUES ?x { 9223372036854775807 1 -1 } }",
        "SELECT ?x { VALUES ?x {1 1.0} } ORDER BY ?x LIMIT 1",
        "SELECT ?x { VALUES ?x {1 1.0} } ORDER BY ?x",
        "SELECT DISTINCT ?x { VALUES (?x ?k) { (1 1) (2 2) (1 3) } } ORDER BY DESC(?k) LIMIT 1",
        "SELECT ?x { { SELECT ?x { VALUES ?x { 2 1 } } ORDER BY ?x } } LIMIT 1",
        "SELECT ?x { VALUES ?x {'1' 1} } ORDER BY ?x OFFSET 1",
    ] {
        reject(text);
    }
    for f in ["SUM", "AVG", "MIN", "MAX", "COUNT"] {
        reject(&format!(
            "SELECT ({f}(?x) AS ?v) {{ VALUES ?x {{1 UNDEF}} }}"
        ));
    }
    for (text, bound, order) in [
        ("SELECT (COUNT(DISTINCT ?x) AS ?n) {VALUES ?x {1 2 2}}",1,None),
        ("SELECT ?x {VALUES ?x {1 2 3} FILTER(?x>1)} ORDER BY ?x LIMIT 1",1,Some(false)),
        ("SELECT (1 AS ?x) {}",1,None),
        ("SELECT (COUNT(*) AS ?n) {VALUES ?x {}}",1,None),
        ("SELECT ?key (COUNT(*) AS ?n) { VALUES ?x {1 2} } GROUP BY (?x+1 AS ?key) HAVING (COUNT(*)>0)",2,None),
        ("SELECT (SUM(?x) AS ?s) (AVG(?x) AS ?a) (MIN(?x) AS ?m) (MAX(?x) AS ?n) {VALUES ?x {1 2 1}}",1,None),
        ("SELECT DISTINCT ?x {VALUES ?x {2 2 UNDEF 1}} ORDER BY DESC(?x) LIMIT 2 OFFSET 1",2,Some(true)),
        ("SELECT ?x {VALUES ?x {'a' 'b' UNDEF}} ORDER BY ?x LIMIT 1",1,Some(false)),
        ("SELECT ?x {VALUES ?x {1}} ORDER BY ?x OFFSET 2",0,Some(false)),
        ("SELECT ?x { { SELECT ?x { VALUES ?x {1 2 3} } } }",3,None),
    ] {
        let c = ClosedSelectPreview::classify(text).unwrap().unwrap_or_else(|| panic!("{text}"));
        assert_eq!((c.row_bound, c.descending), (bound, order));
        let empty = query(&Graph::new(), text).unwrap();
        assert!(empty.rows.len() <= bound);
        assert_eq!(empty.rows, query(&populated(), text).unwrap().rows);
    }
}

#[test]
fn bounds_apply_before_filter_aggregate_or_limit() {
    let values = |n| {
        format!(
            "SELECT ?x {{VALUES ?x {{ {} }} }} ORDER BY ?x LIMIT 1",
            "1 ".repeat(n)
        )
    };
    assert_eq!(
        ClosedSelectPreview::classify(&values(256))
            .unwrap()
            .unwrap()
            .row_bound,
        1
    );
    reject(&values(257));
    let product = (0..8)
        .map(|i| format!("VALUES ?x{i} {{ {} }} ", "1 ".repeat(16)))
        .collect::<String>();
    reject(&format!(
        "SELECT (COUNT(*) AS ?n) {{ {product} FILTER(false) }}"
    ));
    let columns = (0..17).map(|n| format!("?x{n} ")).collect::<String>();
    reject(&format!("SELECT {columns} {{}}"));
    reject(&format!("SELECT ({} AS ?x) {{}}", "1+".repeat(100) + "1"));
    let mut full = "SELECT ?x { VALUES ?x {1} }".to_owned();
    full.push_str(&" ".repeat(MAX_QUERY_BYTES - full.len()));
    assert!(ClosedSelectPreview::classify(&full).is_ok());
    full.push(' ');
    assert_eq!(ClosedSelectPreview::classify(&full), Err(NO));
    let deeply_nested = format!("SELECT ?x {}{}", "{".repeat(8187), "}".repeat(8187));
    assert_eq!(deeply_nested.len(), MAX_QUERY_BYTES);
    assert_eq!(ClosedSelectPreview::classify(&deeply_nested), Err(NO));
}

#[test]
fn engine_backstop_refuses_numeric_capacity_in_filters() {
    use sparq_engine::{
        parse_versioned_query, query_prepared_with_budget_detailed, EvaluationCapacity,
        PreparedQuery, QueryFailure,
    };
    let text = "SELECT ?x { VALUES ?x {1}
        FILTER(9223372036854775807 + 1 > 9223372036854775807) }";
    let preview = ClosedSelectPreview::classify(text).unwrap().unwrap();
    let budget = preview.engine_budget();
    assert_eq!(budget.max_rows, Some(256));
    assert_eq!(budget.max_bytes, Some(16_777_216));
    assert_eq!(budget.ebv_semantics, Some(EbvSemantics::Rec2013));
    assert!(budget.strict_numeric_capacity);
    let (query, labels) =
        parse_versioned_query(SparqlParser::new().with_preserved_path_sequences(), text).unwrap();
    let prepared = PreparedQuery::from_query_with_versions(query, labels).unwrap();
    assert!(matches!(
        query_prepared_with_budget_detailed(&Graph::new(), &prepared, &budget),
        Err(QueryFailure::Capacity(
            EvaluationCapacity::NumericRepresentation
        ))
    ));
}
