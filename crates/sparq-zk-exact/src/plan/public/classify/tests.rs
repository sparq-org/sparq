use super::*;

mod admission;
use crate::Plan;
use sparq_core::Graph;
use sparq_engine::zk::take_preparation_count;
use sparq_engine::{query, EbvSemantics};
use sparq_engine::{query_prepared_with_budget_detailed, PreparedQuery};
use sparq_merkle_suite::columns;

fn populated() -> Graph {
    Graph::load_dataset(
        "<urn:a> <urn:p> <urn:b> .\n<urn:a> <urn:p> <urn:b> <urn:cred:1> .",
        "nq",
    )
    .unwrap()
}

fn syntax(text: &str) {
    SparqlParser::new()
        .with_preserved_path_sequences()
        .parse_query(text)
        .unwrap_or_else(|e| panic!("{text}: {e}"));
}

fn reject(text: &str) {
    syntax(text);
    take_preparation_count();
    assert!(
        matches!(
            ClosedSelectPreview::classify(text),
            Ok(SelectClassification::ReadFreeUnsupported { .. }) | Err(Error::UnsupportedQuery)
        ),
        "{text}"
    );
    assert_eq!(take_preparation_count(), 0);
}

fn reads(text: &str) {
    syntax(text);
    take_preparation_count();
    assert_eq!(
        ClosedSelectPreview::classify(text),
        Ok(SelectClassification::Reads {
            versions: Vec::new()
        }),
        "{text}"
    );
    assert_eq!(take_preparation_count(), 0);
}

fn admitted(text: &str) -> ClosedSelectPreview {
    let Ok(SelectClassification::Admitted(profile)) = ClosedSelectPreview::classify(text) else {
        panic!("not admitted: {text}")
    };
    profile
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
    assert!(!reads::access(&pattern).reads);
    assert_eq!(admitted_shape(&pattern, Profile::Preview), Err(NO));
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
        take_preparation_count();
        let preview = admitted(&text);
        assert_eq!(take_preparation_count(), 0);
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
        let (algebra, versions) = parse(&text).unwrap();
        let prepared = PreparedQuery::from_query_with_versions(algebra, versions).unwrap();
        assert_eq!(take_preparation_count(), 1);
        let strict =
            query_prepared_with_budget_detailed(&Graph::new(), &prepared, &preview.engine_budget())
                .unwrap();
        assert_eq!(strict.vars, [Variable::new("v").unwrap()]);
        let expected = vec![vec![Some(oxrdf::Literal::from("Ax").into())]; count];
        assert_eq!(strict.rows, expected);
        let empty = query(&Graph::new(), &text).unwrap();
        let other = query(&populated(), &text).unwrap();
        assert_eq!(empty.vars, other.vars);
        assert_eq!(empty.rows, other.rows);
        assert_eq!(empty.rows.len(), count);
        if count == 1 {
            assert_eq!(empty.rows[0][0], Some(oxrdf::Literal::from("Ax").into()));
        }
        // Without a label the exact method still applies SPARQL 1.2, where
        // the filter is an error.
        if labels.iter().all(|label| *label == "1.2") {
            let plan = Plan::with_schema(&text, 1, 64, columns::WIDE_SCHEMA).unwrap();
            let actual = plan.program.unwrap().evaluate_public().unwrap().1;
            assert!(actual.select.unwrap().rows.is_empty());
            assert_eq!(
                Plan::bounded(&text, 1, 64).is_ok(),
                Plan::bounded(body, 1, 64).is_ok()
            );
        } else {
            refuse_live(&text);
        }
    }
}

#[test]
fn reductions_and_cuts_have_unambiguous_inputs() {
    let cut = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        SELECT (REPLACE('a-b','-','_') AS ?y)
        WHERE { VALUES ?s { false '0'^^xsd:boolean } }
        HAVING (sameTerm(MIN(?s), false)) LIMIT 1";
    let reference = query(&Graph::new(), cut).unwrap();
    assert_eq!(reference.vars, [Variable::new("y").unwrap()]);
    assert_eq!(
        reference.rows,
        [vec![Some(Term::from(oxrdf::Literal::new_simple_literal(
            "a_b"
        )))]]
    );
    refuse_live(cut);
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
                    let text = format!("SELECT {modifier} (REPLACE('a-b','-','_'{flags}) AS ?y)
                        WHERE {{ VALUES ?s {{ {forms} }} }} HAVING (sameTerm({f}(?s),false)) {tail}");
                    reject(&text);
                    assert_eq!(
                        ClosedSelectPreview::classify(&text),
                        Ok(SelectClassification::ReadFreeUnsupported { versions: vec![] })
                    );
                    refuse_live(&text);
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
        let c = admitted(text);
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
    assert_eq!(admitted(&values(256)).row_bound, 1);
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
    assert_eq!(admitted(&full).row_bound, 1);
    full.push(' ');
    assert_eq!(ClosedSelectPreview::classify(&full), Err(NO));
    let deeply_nested = format!("SELECT ?x {}{}", "{".repeat(8187), "}".repeat(8187));
    assert_eq!(deeply_nested.len(), MAX_QUERY_BYTES);
    assert_eq!(ClosedSelectPreview::classify(&deeply_nested), Err(NO));
}

#[test]
fn engine_backstop_refuses_numeric_capacity_in_filters() {
    use sparq_engine::{parse_versioned_query, EvaluationCapacity, QueryFailure};
    let text = "SELECT ?x { VALUES ?x {1}
        FILTER(9223372036854775807 + 1 > 9223372036854775807) }";
    let preview = admitted(text);
    let budget = preview.engine_budget();
    assert_eq!(budget.max_rows, Some(256));
    assert_eq!(budget.max_bytes, Some(16_777_216));
    assert_eq!(budget.ebv_semantics, Some(EbvSemantics::Rec2013));
    assert!(budget.strict_numeric_capacity);
    assert!(budget.canonical_answers);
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

const SCHEMAS: [u64; 6] = [
    columns::SCHEMA,
    columns::WIDE_SCHEMA,
    columns::NUMERIC_SCHEMA,
    columns::INDEXED_SCHEMA,
    columns::TEXT_SCHEMA,
    columns::REFERENCE_SCHEMA,
];

fn refuse_live(text: &str) {
    take_preparation_count();
    for slots in [1, 4] {
        assert!(
            matches!(Plan::bounded(text, slots, 64), Err(Error::UnsupportedQuery)),
            "{text}"
        );
        for schema in SCHEMAS {
            assert!(
                matches!(
                    Plan::with_schema(text, slots, 64, schema),
                    Err(Error::UnsupportedQuery)
                ),
                "{text}"
            );
            // Setup reconstruction does not use the age shortcut.
            assert!(
                matches!(
                    Program::compile(text, slots, 64, schema, &mut ResourceReport::default()),
                    Err(Error::UnsupportedQuery)
                ),
                "{text}"
            );
        }
    }
    assert_eq!(take_preparation_count(), 0, "{text}");
}

#[test]
fn version_policy_precedes_shortcut_reads_and_setup() {
    let age = crate::tests::QUERY;
    for schema in SCHEMAS {
        for label in [
            "",
            "VERSION '1.2'",
            "VERSION '1.2' VERSION \"1.2\"",
            r"VERSION '1.\u0032'",
        ] {
            assert!(Plan::with_schema(&format!("{label} {age}"), 1, 64, schema)
                .unwrap()
                .is_age_profile());
        }
    }
    for body in [
        age,
        "ASK { ?s ?p ?o }",
        "ASK {}",
        "SELECT (1 AS ?x) {}",
        "SELECT ?o { ?s ?p ?o }",
        "CONSTRUCT { <urn:s> <urn:p> 1 } WHERE {}",
    ] {
        for label in [
            r"\u0056ERSION '\U00000031.2'",
            "VERSION '1.1'",
            "VERSION '1.2-basic'",
            "VERSION '1.3'",
            "VERSION '1.2' VERSION '1.1'",
            "VERSION '1.1' PREFIX e: <urn:e> VERSION '1.2'",
            r"VERSION '1.\u0031'",
            r"\U00000056ERSION '\U00000031.2'",
            r"\u0023 x\U0000000AVERSION '1.2'",
            "# x\\u000A VERSION '1.2'\n",
        ] {
            refuse_live(&format!("{label} {body}"));
        }
    }
    let reading = "SELECT ?v { ?s <https://schema.org/name> ?v }";
    let labelled = format!("VERSION '1.1' {reading}");
    assert_eq!(
        ClosedSelectPreview::classify(&labelled),
        Ok(SelectClassification::Reads {
            versions: vec!["1.1".into()]
        })
    );
    refuse_live(&labelled);
    take_preparation_count();
    Plan::with_schema(reading, 1, 64, columns::WIDE_SCHEMA).unwrap();
    assert_eq!(take_preparation_count(), 0);
    Plan::with_schema(
        "VERSION '1.2' SELECT (1 AS ?v) {}",
        1,
        64,
        columns::WIDE_SCHEMA,
    )
    .unwrap();
    assert_eq!(take_preparation_count(), 1);
}

#[test]
fn escaped_tokens_use_the_production_grammar_on_the_original_bytes() {
    for (escaped, plain) in [
        (
            r#"ASK { ?x <urn:payments:p> "A\u0041"@en }"#,
            r#"ASK { ?x <urn:payments:p> "AA"@en }"#,
        ),
        (
            r"SELECT ('\u00E9\U0001F603' AS ?v) {}",
            "SELECT ('é😃' AS ?v) {}",
        ),
        (
            r"VERSION '1.2' SELECT (<urn:\u00E9> AS ?v) {}",
            "VERSION '1.2' SELECT (<urn:é> AS ?v) {}",
        ),
    ] {
        let parsed = ExactQuery::parse(escaped).unwrap();
        assert_eq!(parsed.source, escaped);
        assert_eq!(parsed.query, parse(plain).unwrap().0);
        assert_eq!(parsed.versions, ["1.2"]);
        let plan = Plan::with_schema(escaped, 1, 64, columns::WIDE_SCHEMA).unwrap();
        assert_eq!(plan.program.unwrap().source, escaped);
    }
    let wrap = |n| {
        format!(
            r"SELECT ({}1{} AS ?v) {{}}",
            r"\u0028".repeat(n),
            r"\U00000029".repeat(n)
        )
    };
    refuse_live(&wrap(DEPTH - 1));
    refuse_live(&wrap(DEPTH));
    for q in [
        r"\u0053ELECT (1 AS ?x) {}",
        r"SELECT ?x \u007b VALUES ?x { 1 } }",
        r"ASK { FILTER(1 < 2) } # \U00000041",
        "ASK { VALUES ?x {1} # \\u000A FILTER(false)\n}",
    ] {
        refuse_live(q);
    }
    let text = format!(r"SELECT ('{}' AS ?v) {{}}", r"\u0028".repeat(DEPTH + 1));
    ExactQuery::parse(&text).unwrap();
    refuse_live(&format!(
        "ASK {{}} # {}",
        r"\u0041".repeat(MAX_QUERY_BYTES / 6)
    ));
    for invalid in [r"\u12", r"\u+041", r"\u0éé", r"\uD800", r"\U00110000"] {
        refuse_live(&format!("SELECT ('{invalid}' AS ?x) {{}}"));
    }
}

#[test]
fn reads_do_not_hide_extensions_and_modifiers_do_not_hide_refusals() {
    for text in [
        "SELECT ?x { VALUES ?x {1} LATERAL { VALUES ?y {2} } }",
        "SELECT (MIN(?x) AS ?m) { { VALUES ?x {1 1.0} } UNION { VALUES ?x {1} } }",
        "SELECT ?x { VALUES ?x {1} OPTIONAL {VALUES ?y {1} FILTER(?x=?y)} }",
        "SELECT (SUM(?x) AS ?s) { { SELECT ?x { VALUES ?x {3 1 2} } ORDER BY ?x LIMIT 2 } }",
        "SELECT ?x { VALUES ?x {'ab' 'cd'} } ORDER BY STRLEN(?x) LIMIT 1",
        "SELECT (COUNT(?x) AS ?n) { VALUES ?x {1 2} FILTER(true) }",
        "SELECT (IF(true,'a',ADJUST(1,2)) AS ?v) {}",
        "SELECT ?v { ?s <https://schema.org/name> ?v FILTER(true || ADJUST(1,2)) }",
        "ASK { FILTER EXISTS { ?s ?p ?o FILTER (true || ADJUST(1,2)) } }",
        "ASK { GRAPH ?g { ?s ?p ?o FILTER(true || ADJUST(1,2)) } }",
        "CONSTRUCT {} WHERE { ?s ?p ?o FILTER(true || ADJUST(1,2)) }",
    ] {
        syntax(text);
        refuse_live(text);
    }
    for agg in ["MIN", "MAX", "SUM", "AVG", "COUNT"] {
        refuse_live(&format!(
            "SELECT ({agg}(?x) AS ?v) {{ VALUES ?x {{1 UNDEF}} }}"
        ));
    }
}

#[test]
fn order_keys_and_group_aliases_match_independent_typed_answers() {
    let number = |i: i64| Some(Term::from(oxrdf::Literal::from(i)));
    for (text, expected) in [
        ("SELECT ?v { VALUES ?v { 9007199254740993 9007199254740992 UNDEF } } ORDER BY ?v LIMIT 2",
            vec![vec![None], vec![number(9007199254740992)]]),
        ("SELECT DISTINCT ?v {VALUES ?v { 2 1 2 UNDEF }} ORDER BY DESC(?v)",
            vec![vec![number(2)], vec![number(1)], vec![None]]),
        ("SELECT (COUNT(*) AS ?n) {VALUES ?x {1 1 2}} GROUP BY (?x AS ?k) HAVING (?k=1)",
            vec![vec![number(2)]]),
        ("SELECT ?k (COUNT(*) AS ?n) {VALUES ?x {1 1 2} BIND(?x AS ?k)} GROUP BY ?k HAVING (?k=1)",
            vec![vec![number(1),number(2)]]),
        ("SELECT ?k (COUNT(*) AS ?n) {VALUES ?x {1 1 2}} GROUP BY (?x AS ?k) HAVING (?k=1)",
            vec![vec![number(1),number(2)]]),
    ] {
        let profile = admitted(text);
        let (tree,labels) = parse(text).unwrap();
        let prepared = PreparedQuery::from_query_with_versions(tree,labels).unwrap();
        let actual = query_prepared_with_budget_detailed(&Graph::new(),&prepared,&profile.engine_budget()).unwrap();
        assert_eq!(actual.rows,expected, "{text}");
        let plan = Plan::with_schema(text,1,64,columns::WIDE_SCHEMA).unwrap_or_else(|e| panic!("{text} {e:?}"));
        assert_eq!(plan.program.unwrap().evaluate_public().unwrap().1.select.unwrap().rows, expected, "{text}");
    }
    for text in [
        "SELECT ?v {VALUES ?v {1 1.0} BIND(1 AS ?z)} ORDER BY ?v",
        "SELECT (?x AS ?v) {VALUES ?x {1 '1'}} ORDER BY ?v",
    ] {
        admitted(text);
        for schema in SCHEMAS {
            assert!(Plan::with_schema(text, 1, 64, schema).is_err(), "{text}");
        }
    }
}

#[test]
fn source_nesting_is_limited_before_algebra_simplification() {
    for opener in ["{", "(", "ABS("] {
        let wrap = |n: usize| {
            if opener == "{" {
                format!("SELECT * {}{}", "{".repeat(n), "}".repeat(n))
            } else {
                format!(
                    "SELECT ({}1{} AS ?x) {{}}",
                    opener.repeat(n - 1),
                    ")".repeat(n - 1)
                )
            }
        };
        let at_limit = wrap(DEPTH);
        nesting::check(&at_limit).unwrap();
        parse(&at_limit).unwrap();
        let above = wrap(DEPTH + 1);
        assert_eq!(nesting::check(&above), Err(NO));
        assert_eq!(ClosedSelectPreview::classify(&above), Err(NO));
        refuse_live(&above);
    }
    let extra = "(".repeat(DEPTH + 1);
    for value in [
        format!("'{extra}'"),
        format!("\"{extra}\""),
        format!("'''\\'{extra}'''"),
        format!("\"\"\"\\\"{extra}\"\"\""),
        format!("<urn:{extra}>"),
    ] {
        admitted(&format!("SELECT ({value} AS ?x) {{}} # {extra}"));
    }
    admitted("PREFIX : <urn:p> SELECT (:a\\#b\\( AS ?x) { FILTER(1 < 2) }");
    // As in IRIREF_TOKEN, a '<' with a complete IRI before the next
    // delimiter cannot introduce a comparison, even without spaces.
    let comparison = |n: usize, separator: &str| {
        format!(
            "SELECT (1<{}2{}{separator}3>1 AS ?x) {{}}",
            "(".repeat(n),
            ")".repeat(n)
        )
    };
    let iri = comparison(DEPTH, "&&");
    assert!(nesting::check(&iri).is_ok());
    assert!(SparqlParser::new().parse_query(&iri).is_err());
    parse(&comparison(DEPTH - 1, " && ")).unwrap();
    assert_eq!(nesting::check(&comparison(DEPTH, " && ")), Err(NO));
    assert_eq!(nesting::check(&comparison(DEPTH, "||")), Err(NO));
}

#[test]
fn check_order_refuses_mixed_typed_cells() {
    let number = Some(Term::from(oxrdf::Literal::from(1)));
    let string = Some(Term::from(oxrdf::Literal::from("1")));
    assert_eq!(check_order(&[vec![None], vec![number.clone()]]), Ok(()));
    assert_eq!(
        check_order(&[vec![number.clone()], vec![string.clone()]]),
        Err(NO)
    );
    assert_eq!(check_order(&[vec![string], vec![number]]), Err(NO));
    assert_eq!(check_order(&[vec![None, None]]), Err(NO));
    assert_eq!(
        check_order(&[vec![Some(Term::NamedNode(
            oxrdf::NamedNode::new("urn:a").unwrap()
        ))]]),
        Err(NO)
    );
}

#[test]
fn table_layouts_are_independent_of_the_native_screen() {
    let number = |n: i64| Some(Term::from(oxrdf::Literal::from(n)));
    let string = |s: &str| Some(Term::from(oxrdf::Literal::new_simple_literal(s)));
    for (text, expected, folded) in [
        (
            "SELECT (SAMPLE(?x) AS ?v) { VALUES ?x {1 2} }",
            vec![vec![number(1)]],
            false,
        ),
        (
            "SELECT (GROUP_CONCAT(?x) AS ?v) { VALUES ?x {'a' 'b'} }",
            vec![vec![string("a b")]],
            false,
        ),
        (
            "SELECT (GROUP_CONCAT(DISTINCT ?x; SEPARATOR=',') AS ?v) { VALUES ?x {'a' 'b' 'b'} }",
            vec![vec![string("a,b")]],
            false,
        ),
        (
            "SELECT ?x { {SELECT ?x {VALUES ?x {1 1 2}} LIMIT 2} } VALUES ?x {1}",
            vec![vec![number(1)], vec![number(1)]],
            false,
        ),
        (
            "SELECT (SUM(?x+1) AS ?n) { VALUES ?x {1 2} }",
            vec![vec![number(5)]],
            true,
        ),
        (
            "SELECT (SUM((?n-2) * ?m) AS ?v) { VALUES (?n ?m) {(2 4) (-1 3)} }",
            vec![vec![number(-9)]],
            true,
        ),
    ] {
        assert!(matches!(
            ClosedSelectPreview::classify(text),
            Ok(SelectClassification::ReadFreeUnsupported { .. })
        ));
        assert_eq!(query(&Graph::new(), text).unwrap().rows, expected);
        for slots in [1, 4] {
            take_preparation_count();
            let mut report = ResourceReport::default();
            let program =
                Program::compile(text, slots, 64, columns::WIDE_SCHEMA, &mut report).unwrap();
            assert_eq!(take_preparation_count(), usize::from(folded), "{text}");
            assert_eq!(report.public_projection, folded, "{text}");
            assert!(program.requires_selection);
            assert_eq!(
                program.evaluate_public().unwrap().1.select.unwrap().rows,
                expected,
                "{text}"
            );
        }
    }
}

#[test]
fn table_and_arithmetic_guards_precede_preparation() {
    for text in [
        "SELECT (SUM(?x+1) AS ?v) {VALUES ?x {9223372036854775807}}",
        "SELECT (SUM(?x-2) AS ?v) {VALUES ?x {-9223372036854775807}}",
        "SELECT (SUM(?x*2) AS ?v) {VALUES ?x {4000000000000000000 4000000000000000000}}",
        "SELECT (SUM((?x*?x)*0) AS ?v) {VALUES ?x {3037000500}}",
        "SELECT (AVG(?x*2) AS ?v) {VALUES ?x {1 UNDEF}}",
        "SELECT (SUM(?x+1) AS ?v) {VALUES ?x {1.0 2.0}}",
        "SELECT (SUM(?x+1) AS ?v) {VALUES ?x {1 2} FILTER(true)}",
        "SELECT (SUM(?x+1) AS ?v) {VALUES ?x {1 2}} LIMIT 1",
        "SELECT (SAMPLE(?x) AS ?v) {VALUES ?x {1 UNDEF}}",
        "SELECT (GROUP_CONCAT(IF(true,'a',STR(RAND()))) AS ?v) {VALUES ?x {1 2}}",
        "SELECT (SAMPLE(?x) AS ?v) (MAX(?x) AS ?m) {VALUES ?x {1 1.0}}",
        "SELECT ?m {{SELECT (MIN(?x) AS ?m) {VALUES ?x {1 1.0}} LIMIT 1}} VALUES ?m {1}",
    ] {
        syntax(text);
        refuse_live(text);
    }
}

#[test]
fn nested_cuts_are_limited() {
    let nest = |n: usize, wrap: fn(String) -> String| {
        (0..n).fold("SELECT ?x { ?s <urn:p> ?x }".to_owned(), |q, _| wrap(q))
    };
    let too_deep = |q: &str| {
        let query = parse(q).unwrap().0;
        let Query::Select { pattern, .. } = &query else {
            unreachable!()
        };
        reads::access(pattern).too_deep
    };
    let page: fn(String) -> String =
        |q| format!("SELECT ?x {{ {{ {q} }} UNION {{ ?s <urn:q> ?x }} }} ORDER BY ?x LIMIT 1");
    let least: fn(String) -> String =
        |q| format!("SELECT (MIN(?y) AS ?x) {{ {{ SELECT (?x AS ?y) {{ {q} }} }} }}");
    for wrap in [page, least] {
        for n in [0, 1, CUTS] {
            assert!(!too_deep(&nest(n, wrap)), "{n}");
        }
        let above = nest(CUTS + 1, wrap);
        assert!(too_deep(&above));
        refuse_live(&above);
    }
    let offset: fn(String) -> String = |q| format!("SELECT ?x {{ {{ {q} }} }} OFFSET 1");
    let exists: fn(String) -> String =
        |q| format!("SELECT ?x {{ ?s <urn:p> ?x FILTER EXISTS {{ {{ {q} LIMIT 1 }} }} }}");
    for wrap in [offset, exists] {
        assert!(!too_deep(&nest(CUTS, wrap)));
        assert!(too_deep(&nest(CUTS + 1, wrap)));
    }
    // Different cuts share one limit. Siblings do not add up.
    let half = nest(CUTS / 2, least);
    let mixed = |n| (0..n).fold(half.clone(), |q, _| page(q));
    assert!(!too_deep(&mixed(CUTS / 2)));
    assert!(too_deep(&mixed(CUTS / 2 + 1)));
    let full = nest(CUTS, page);
    assert!(!too_deep(&format!(
        "SELECT ?x {{ {{ {full} }} {{ {full} }} UNION {{ {full} }} }}"
    )));
    let same: fn(String) -> String = |q| format!("SELECT ?x {{ {{ {q} }} FILTER(?x != 1) }}");
    assert!(!too_deep(&nest(CUTS + 1, same)));
}
