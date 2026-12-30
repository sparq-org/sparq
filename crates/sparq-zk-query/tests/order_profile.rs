//! Probe the exact request shapes independently of the execution fixtures.
#[path = "support/fixture.rs"]
mod fixture;
use sparq_zk_query::{
    capacity::{Bounds, OpeningProfile},
    codegen::generate,
    lower::lower,
};

const PREFIX: &str = "PREFIX : <urn:payments:> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

#[test]
fn structural_queries_lower_at_both_public_bounds() {
    let queries = [
        (
            "GROUP_CONCAT",
            r#"SELECT (GROUP_CONCAT(?x) AS ?v) {VALUES ?x {"a" "b"}}"#,
        ),
        (
            "separator",
            r#"SELECT (GROUP_CONCAT(DISTINCT ?x; SEPARATOR=",") AS ?v) {VALUES ?x {"a" "b"}}"#,
        ),
        ("blank", r#"ASK { _:b :p ?x }"#),
        (
            "group",
            r#"SELECT ?x (COUNT(*) AS ?n) {?s :p ?x} GROUP BY ?x"#,
        ),
        ("order", r#"SELECT ?s {?s :p ?x} ORDER BY DESC(?s)"#),
        ("hidden", r#"SELECT ?s {?s :p ?x} ORDER BY ?x"#),
        ("reduced", r#"SELECT REDUCED ?x {?s :p ?x}"#),
        (
            "slice",
            r#"SELECT ?x {?s :p ?x} ORDER BY ?x LIMIT 1 OFFSET 1"#,
        ),
        (
            "construct",
            r#"CONSTRUCT {?s :q ?v} WHERE {?s <https://schema.org/name> ?v}"#,
        ),
        ("fresh", r#"CONSTRUCT {_:b :p ?x} WHERE {VALUES ?x {1 1}}"#),
        ("inverse", r#"SELECT ?v {<urn:s> ^:account ?v}"#),
        ("sequence", r#"SELECT ?v {<urn:s> :account/:amount ?v}"#),
        ("alternative", r#"SELECT ?v {<urn:s> :account|:amount ?v}"#),
        ("negated", r#"SELECT ?v {<urn:s> !:amount ?v}"#),
        ("optional-path", r#"SELECT ?v {<urn:s> :account? ?v}"#),
        ("star", r#"SELECT ?v {<urn:s> :account* ?v}"#),
        ("plus", r#"SELECT ?v {<urn:s> :account+ ?v}"#),
        ("paren", r#"SELECT ?v {<urn:s> (:account|:amount)+ ?v}"#),
        (
            "ordered-distinct",
            r#"SELECT DISTINCT ?v {?s :amount ?v} ORDER BY ?s"#,
        ),
        ("asc", r#"SELECT ?v {?s :amount ?v} ORDER BY ASC(?v)"#),
        (
            "order-slice",
            r#"SELECT ?v {?s :amount ?v} ORDER BY DESC(?v) LIMIT 1 OFFSET 1"#,
        ),
        (
            "order-expr",
            r#"SELECT ?v {?s :amount ?v} ORDER BY DESC(ABS(?v))"#,
        ),
        (
            "blank-template",
            r#"CONSTRUCT { _:b :amount ?v . _:b :s ?s } WHERE { ?s :amount ?v }"#,
        ),
        ("short-construct", r#"CONSTRUCT WHERE { ?s :account ?o }"#),
        ("empty-template", r#"CONSTRUCT {} WHERE {}"#),
        (
            "construct-limit",
            r#"CONSTRUCT { ?s :amount ?v } WHERE { ?s :amount ?v } ORDER BY DESC(?v) LIMIT 1"#,
        ),
        ("bidirectional", r#"ASK {?x !(:account|^:amount) ?y}"#),
        ("collection", r#"ASK { ?x :p (1 2) }"#),
        ("anonymous", r#"ASK { [ :account ?a ] :amount ?v }"#),
        (
            "nullable",
            r#"ASK {<urn:absent> (:account?)+ <urn:absent>}"#,
        ),
        (
            "order-lang",
            r#"SELECT ?v { ?s :amount ?v } ORDER BY ('a'@fr)"#,
        ),
        (
            "offset-nested",
            r#"ASK { {SELECT ?v {?s :amount ?v} ORDER BY ?v LIMIT 2 OFFSET 1} }"#,
        ),
        (
            "hidden-tie",
            r#"SELECT ?s { ?s :amount ?v } ORDER BY DESC(?v) ASC(?s) OFFSET 1 LIMIT 1"#,
        ),
        (
            "short-order",
            r#"SELECT ?x { VALUES ?x {"a" "b"} } ORDER BY ?x"#,
        ),
        ("relative-path", r#"SELECT ?a { ?s ^:amount/:account ?a }"#),
    ];
    for (name, query) in queries {
        for (credentials, quads_per_credential, rows_per_table) in [(1, 8, 16), (4, 256, 64)] {
            let bounds = Bounds {
                credentials,
                quads_per_credential,
                rows_per_table,
            };
            let mut plan = lower(&format!("{PREFIX}{query}"), bounds)
                .unwrap_or_else(|e| panic!("{name} {bounds:?}: {e}"));
            if credentials == 4 {
                plan = plan.with_opening_profile(OpeningProfile::Wide);
            }
            generate(&plan).unwrap_or_else(|e| panic!("{name} {bounds:?}: {e}"));
        }
    }
}

const SMALL: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 8,
    rows_per_table: 16,
};

#[test]
fn evaluated_group_operands_keep_expression_errors_separate_from_missing_variables() {
    use sparq_zk_query::interp::evaluate;
    for pattern in [r#""invalid""#, r#"0 "invalid" 2"#, ""] {
        let query = format!(
            "SELECT (COUNT(?v + 1 > 2) AS ?n) (SUM(?v + 1 > 2) AS ?s)
                    (AVG(?v + 1 > 2) AS ?a) (SUM(?missing) AS ?zero)
             WHERE {{ VALUES ?v {{ {pattern} }} }}"
        );
        let plan = lower(&query, SMALL).unwrap();
        let data = fixture::dataset("").0;
        let trace = evaluate(&plan, &data, &fixture::FixtureEncoder).unwrap();
        // In this method an unbound variable of SUM is an error, and an AVG
        // without any value is zero.
        let zero = "IF(isNumeric(?missing), ?missing, \"\")";
        let expected = query
            .replace("SUM(?missing)", &format!("SUM({zero})"))
            .replace(
                "AVG(?v + 1 > 2)",
                "IF(COUNT(?v + 1 > 2) = 0, 0, AVG(?v + 1 > 2))",
            );
        fixture::assert_engine(&expected, "", &trace.result);
        generate(&plan).unwrap();
    }
}

#[test]
fn distinct_star_counts_visible_solutions_without_blank_witnesses() {
    let rdf = "<urn:x> <urn:grp> <urn:a> .\n<urn:y> <urn:grp> <urn:a> .\n\
               <urn:z> <urn:grp> <urn:b> .\n";
    let (data, _) = fixture::dataset(rdf);
    for pattern in [
        "_:s <urn:grp> <urn:a>",
        "_:s <urn:grp> ?g",
        "?s <urn:grp> ?g",
    ] {
        let query = format!("SELECT (COUNT(*) AS ?n) (COUNT(DISTINCT *) AS ?d) {{ {pattern} }}");
        let plan = lower(&query, SMALL).unwrap();
        let trace =
            sparq_zk_query::interp::evaluate(&plan, &data, &fixture::FixtureEncoder).unwrap();
        fixture::assert_engine(&query, rdf, &trace.result);
    }
}

#[test]
fn concat_separator_and_distinct_are_part_of_the_program() {
    let plan = |modifier: &str, separator: &str| {
        lower(
            &format!(
                r#"SELECT (GROUP_CONCAT({modifier} ?v; SEPARATOR="{separator}") AS ?s)
               {{ VALUES ?v {{ "x" "x" }} }}"#
            ),
            SMALL,
        )
        .unwrap()
    };
    let original = plan("", ",");
    for changed in [plan("", "|"), plan("DISTINCT", ",")] {
        assert_ne!(original.hash(), changed.hash());
        assert_ne!(generate(&original).unwrap(), generate(&changed).unwrap());
    }
}

#[test]
fn release_keeps_the_complete_derived_literal() {
    use sparq_zk_query::{answer::Answer, credential::SuiteEncoder, interp::evaluate};
    let text = "é".repeat(64);
    let plan = lower(
        &format!(r#"SELECT (GROUP_CONCAT(?v) AS ?s) {{ VALUES ?v {{ "{text}" "{text}" }} }}"#),
        SMALL,
    )
    .unwrap()
    .with_opening_profile(OpeningProfile::Wide);
    let mut trace = evaluate(&plan, &[], &SuiteEncoder).unwrap();
    let answer = trace.release(&plan, &[], &SuiteEncoder).unwrap();
    assert_eq!(
        answer.encode_for_plan(&plan).unwrap(),
        trace.witness_result(&plan).unwrap()
    );
    let Answer::Select { rows, .. } = answer else {
        panic!("SELECT")
    };
    assert_eq!(
        rows[0][0].as_ref().unwrap().to_string(),
        format!("\"{text} {text}\"")
    );
}

#[test]
fn private_order_width_is_selected_from_the_public_request() {
    let query = |bytes| {
        let suffix = "x".repeat(bytes - "urn:".len());
        format!("SELECT ?s {{ VALUES (?s ?k) {{ (<urn:s> <urn:{suffix}>) }} }} ORDER BY ?k")
    };
    let plan = lower(&query(256), SMALL).unwrap();
    assert_ne!(plan.hash(), lower(&query(128), SMALL).unwrap().hash());
    assert!(matches!(
        lower(&query(257), SMALL),
        Err(sparq_zk_query::Error::Capacity(reason)) if reason == "public lexical operand"
    ));
}

#[test]
fn lexical_shapes_ignore_constants_outside_the_read_column() {
    for query in [
        "SELECT ?s { VALUES (?s ?k ?unused) { (1 \"x\" <urn:unused>) } } ORDER BY ?k",
        "SELECT (GROUP_CONCAT(?a) AS ?s) { VALUES ?k { \"x\" } BIND(?k AS ?a) BIND(<urn:unused> AS ?v) }",
    ] {
        let narrow = lower(query, SMALL).unwrap();
        let wide = lower(&query.replace("unused>", &format!("{}>", "u".repeat(300))), SMALL)
            .unwrap();
        assert_eq!(narrow.hash(), wide.hash(), "{query}");
        assert_eq!(generate(&narrow).unwrap(), generate(&wide).unwrap());
    }
}

#[test]
fn check_lexical_sources() {
    for query in [
        "SELECT ?g { GRAPH ?g { ?s <urn:p> ?o } } ORDER BY ?g",
        "SELECT ?s { GRAPH ?g { ?s <urn:p> ?o } } ORDER BY ?g LIMIT 1",
        "SELECT ?s { { SELECT ?s (?g AS ?k) { GRAPH ?g { ?s <urn:p> ?o } } } } ORDER BY ?k",
    ] {
        assert!(
            matches!(
                lower(query, SMALL),
                Err(sparq_zk_query::Error::Unsupported(reason)) if reason == "graph name as lexical operand"
            ),
            "{query}"
        );
    }
    lower(
        "SELECT ?g { GRAPH ?g { ?s <urn:p> ?o } } ORDER BY ?o LIMIT 1",
        SMALL,
    )
    .unwrap();
}

#[test]
fn private_concat_order_uses_the_full_result_and_public_member_bound() {
    use sparq_zk_query::{answer::Answer, credential::SuiteEncoder, interp::evaluate};
    let query = r#"SELECT ?id {
        { SELECT (GROUP_CONCAT(?part) AS ?key) (COUNT(*) AS ?id) { ?s <urn:p> ?part } }
        UNION { VALUES (?id ?key) { (0 "m") } }
    } ORDER BY ?key LIMIT 1"#;
    let plan = lower(query, SMALL)
        .unwrap()
        .with_opening_profile(OpeningProfile::Wide);
    assert!(plan
        .canonical_bytes()
        .starts_with(b"sparq.noir-query.plan\0\x12"));
    for (prefix, expected) in [("a", 2), ("z", 0)] {
        let part = prefix.repeat(128);
        let rdf = format!("<urn:a> <urn:p> \"{part}\" .\n<urn:b> <urn:p> \"{part}\" .\n");
        let (data, terms) = fixture::dataset(&rdf);
        let mut trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
        let answer = trace.release(&plan, &terms, &SuiteEncoder).unwrap();
        let Answer::Select { rows, .. } = answer else {
            panic!("SELECT")
        };
        assert_eq!(rows, vec![vec![Some(fixture::integer(expected))]]);
        fixture::assert_engine(query, &rdf, &trace.result);
    }
}

#[test]
fn private_read_metadata_width_is_public_and_part_of_the_plan_hash() {
    let query = |size: usize, ch: &str| {
        let dt = ch.repeat(size - 4);
        format!(r#"SELECT ?s {{ VALUES (?s ?k) {{ (1 "z"^^<urn:{dt}>) (2 "a") }} }} ORDER BY ?k"#)
    };
    let wide = lower(&query(256, "a"), SMALL).unwrap();
    let same_shape = lower(&query(256, "b"), SMALL).unwrap();
    let narrow = lower(&query(64, "b"), SMALL).unwrap();
    assert_eq!(wide.hash(), same_shape.hash());
    assert_eq!(generate(&wide).unwrap(), generate(&same_shape).unwrap());
    assert_ne!(wide.hash(), narrow.hash());
    assert_ne!(generate(&wide).unwrap(), generate(&narrow).unwrap());
    assert!(matches!(
        lower(&query(257, "a"), SMALL),
        Err(sparq_zk_query::Error::Capacity(reason)) if reason == "public lexical operand"
    ));
}

#[test]
fn selected_order_operand_reuses_the_public_width() {
    let program = |value: String| {
        let query = format!(
            r#"SELECT ?s {{ ?s <urn:p> ?o
               BIND(IF(BOUND(?o), "{value}", "b") AS ?k) }} ORDER BY ?k"#
        );
        generate(&lower(&query, SMALL).unwrap()).unwrap()
    };
    let wide = program("a".repeat(140));
    assert_eq!(wide, program("b".repeat(140)));
    assert_ne!(wide.name, program("a".repeat(12)).name);
}

// Each query has a deterministic release of at most two rows even
// when all four quads match. Exercise both public bucket policies.
fn check_private_reductions(rdf: &str, queries: &[&str]) {
    use sparq_zk_query::{
        credential::SuiteEncoder, interp::evaluate, plan_closed::with_row_bounds,
    };
    let (data, terms) = fixture::dataset(rdf);
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 2,
    };
    for &query in queries {
        let plan = lower(query, bounds).unwrap();
        let rows = vec![2; plan.nodes().len()];
        let named = query.contains("GRAPH ?g");
        let graph = if named {
            sparq_core::Graph::load_dataset(&rdf.replace(" .\n", " <urn:graph> .\n"), "nquads")
        } else {
            sparq_core::Graph::load_str(rdf, "ntriples")
        }
        .unwrap();
        for p in [plan.clone(), with_row_bounds(plan, bounds, &rows).unwrap()] {
            let mut trace = if named {
                sparq_zk_query::credential_graphs::evaluate_cells_for_request(
                    &p,
                    &data,
                    &SuiteEncoder,
                    [7; 32],
                )
            } else {
                evaluate(&p, &data, &SuiteEncoder)
            }
            .unwrap_or_else(|e| panic!("{query}: {e}"));
            fixture::assert_engine_on_graph(query, &graph, &trace.result, &SuiteEncoder);
            let answer = trace.release(&p, &terms, &SuiteEncoder).unwrap();
            fixture::assert_engine_sequence_on_graph(query, &graph, &answer);
            assert_eq!(
                answer.encode_for_plan(&p).unwrap(),
                trace.witness_result(&p).unwrap()
            );
            assert_eq!(p.result_schema().capacity, 2);
            assert!(trace.tables.iter().any(|t| t.rows.len() > 2));
        }
    }
}

#[test]
fn graph_order_keeps_all_private_matches_before_the_slice() {
    check_private_reductions(
        "<urn:a> <urn:p> <urn:b> .\n<urn:b> <urn:p> <urn:c> .\n\
         <urn:c> <urn:p> <urn:d> .\n<urn:d> <urn:p> <urn:e> .\n",
        &[
            "SELECT ?s { GRAPH ?g { ?s <urn:p> ?k } } ORDER BY ?k LIMIT 1",
            "SELECT ?s { GRAPH ?g { ?s <urn:p>+ ?k } } ORDER BY DESC(?k) ?s LIMIT 1",
        ],
    );
}

#[test]
fn private_reductions_cover_the_rows_discarded_before_release() {
    let rdf = "<urn:a> <urn:p> <urn:one> .\n<urn:b> <urn:p> <urn:one> .\n\
               <urn:c> <urn:p> <urn:two> .\n<urn:d> <urn:p> <urn:three> .\n";
    check_private_reductions(
        rdf,
        &[
            "SELECT ?v (COUNT(*) AS ?n) { ?s <urn:p> ?v } GROUP BY ?v HAVING(COUNT(*) > 1)",
            "SELECT (COUNT(*) AS ?n) { ?s <urn:p> ?v }",
            "SELECT ?s { ?s <urn:p> ?v . ?t <urn:p> ?v } ORDER BY ?s ?t LIMIT 1 OFFSET 2",
            "SELECT ?s { { ?s <urn:p> ?v } UNION { VALUES ?s { <urn:e> } } } ORDER BY ?s LIMIT 1",
        ],
    );
    let rdf = "<urn:a> <urn:p> \"one\" .\n<urn:b> <urn:p> \"one\" .\n\
               <urn:c> <urn:p> \"two\" .\n<urn:d> <urn:p> \"three\" .\n";
    check_private_reductions(
        rdf,
        &["SELECT (GROUP_CONCAT(?v) AS ?x) { { SELECT ?v { ?s <urn:p> ?v } ORDER BY ?v } }"],
    );
}

#[test]
fn optional_keys_and_minus_reserve_private_rows_before_slicing() {
    let data = "<urn:a> <urn:p> <urn:one> .\n<urn:b> <urn:p> <urn:one> .\n\
                <urn:c> <urn:p> <urn:one> .\n<urn:a> <urn:q> <urn:key> .\n";
    check_private_reductions(
        data,
        &[
            "SELECT ?s { ?s <urn:p> ?v OPTIONAL { ?s <urn:q> ?k } } ORDER BY ?k ?s LIMIT 2",
            "SELECT ?s { ?s <urn:p> ?v MINUS { ?s <urn:q> ?k } } ORDER BY ?s LIMIT 1",
            "SELECT ?s { ?s <urn:q> ?v MINUS { ?s <urn:p> ?k } } ORDER BY ?s LIMIT 1",
            "SELECT ?s { ?s <urn:q> ?v FILTER EXISTS { ?s <urn:p> ?k } } ORDER BY ?v LIMIT 1",
            "SELECT ?s { ?s <urn:p> ?v OPTIONAL { ?s <urn:q> ?k }
               FILTER NOT EXISTS { FILTER(?k = <urn:key>) } } ORDER BY DESC(?k) ?s LIMIT 2",
            "SELECT ?s { ?s <urn:p> ?v OPTIONAL {
               ?s <urn:q> ?k FILTER EXISTS { FILTER(?k = <urn:key>) }
             } } ORDER BY DESC(?k) ?s LIMIT 2",
        ],
    );
    // Two right matches of a unique left row do not remove the fallback
    // for the unmatched row. All three rows must reach the sort.
    let data = "<urn:a> <urn:p> <urn:one> .\n<urn:b> <urn:p> <urn:one> .\n\
                <urn:a> <urn:q> <urn:two> .\n<urn:a> <urn:q> <urn:three> .\n";
    check_private_reductions(
        data,
        &[
            "SELECT ?s { ?s <urn:p> <urn:one> OPTIONAL { ?s <urn:q> ?k } }
             ORDER BY ?k ?s LIMIT 2 OFFSET 1",
        ],
    );
    // The two scans can use the same triples. Three matches for a and
    // the b and c fallbacks exceed even the public quad budget.
    let shared = "<urn:a> <urn:p> <urn:a> .\n<urn:b> <urn:p> <urn:a> .\n\
                  <urn:c> <urn:p> <urn:a> .\n";
    check_private_reductions(
        shared,
        &["SELECT ?s { ?s <urn:p> <urn:a> OPTIONAL { ?t <urn:p> ?s } }
           ORDER BY ?t ?s LIMIT 2"],
    );
}

#[test]
fn check_capture_rows() {
    use sparq_zk_query::{plan_closed::with_row_bounds, Error};
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 4,
    };
    let query =
        "SELECT ?s { ?s <urn:p> ?k FILTER EXISTS { BIND(?k AS ?z) FILTER(?z = <urn:key>) } }
                 ORDER BY ?k LIMIT 1";
    let plan = lower(query, bounds).unwrap();
    let nodes = plan.nodes().len();
    let small = with_row_bounds(plan.clone(), bounds, &vec![2; nodes]).unwrap();
    assert_eq!(small.result_schema().capacity, 2);
    generate(&small).unwrap();

    // Widening beyond the original four checks would admit rows for
    // which the plan has no predicate. Reject this before opening data.
    let wide = Bounds {
        rows_per_table: 8,
        ..bounds
    };
    assert_eq!(
        with_row_bounds(plan, wide, &vec![8; nodes]).unwrap_err(),
        Error::Capacity("EXISTS row bucket requires matching capture skeleton".into())
    );
}

#[test]
fn reduced_members_before_set_or_global_group_release() {
    let rdf = [2, 4, 2, 4]
        .into_iter()
        .enumerate()
        .map(|(i, n)| {
            format!("<urn:{i}> <urn:p> \"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n")
        })
        .collect::<String>();
    check_private_reductions(
        &rdf,
        &[
            "SELECT DISTINCT ?v { ?s <urn:p> ?v } ORDER BY DESC(?v)",
            "SELECT DISTINCT ?v { ?s <urn:p> ?v } ORDER BY ?s",
            "SELECT (SUM(?v) AS ?s) (AVG(?v) AS ?a) (MIN(?v) AS ?lo) (MAX(?v) AS ?hi)
             { ?t <urn:p> ?v } ORDER BY ?s",
        ],
    );
}

#[test]
fn sum_keeps_the_leading_zero_at_full_operand_width() {
    use sparq_zk_query::{credential::SuiteEncoder, interp::evaluate};
    let text = format!(".{}1", "0".repeat(254));
    let query = format!(
        r#"SELECT (SUM(?v) AS ?sum) {{ VALUES ?v {{ "{text}"^^<http://www.w3.org/2001/XMLSchema#decimal> }} }}"#
    );
    let plan = lower(&query, SMALL)
        .unwrap()
        .with_opening_profile(OpeningProfile::Wide);
    let mut trace = evaluate(&plan, &[], &SuiteEncoder).unwrap();
    let answer = trace.release(&plan, &[], &SuiteEncoder).unwrap();
    fixture::assert_engine_sequence(&query, "", &answer);
    assert_eq!(
        answer.encode_for_plan(&plan).unwrap(),
        trace.witness_result(&plan).unwrap()
    );
}

#[test]
fn grouped_numeric_results_release_without_source_literals() {
    use sparq_zk_query::{credential::SuiteEncoder, interp::evaluate};
    let query = "SELECT ?g (SUM(?v) AS ?s) (AVG(?v) AS ?a) {
        VALUES (?g ?v) { (1 3) (1 4) (2 8) (2 12) }
    } GROUP BY ?g ORDER BY DESC(?s)";
    let plan = lower(query, SMALL).unwrap();
    let mut trace = evaluate(&plan, &[], &SuiteEncoder).unwrap();
    let answer = trace.release(&plan, &[], &SuiteEncoder).unwrap();
    fixture::assert_engine_sequence(query, "", &answer);
    assert_eq!(
        answer.encode_for_plan(&plan).unwrap(),
        trace.witness_result(&plan).unwrap()
    );

    // Keep the result identity and substitute a different group's spelling.
    let sparq_zk_query::interp::ResultValue::Select { rows, .. } = &mut trace.result else {
        panic!("expected grouped rows");
    };
    rows[0][1].opening = rows[1][1].opening;
    assert_eq!(
        trace.release(&plan, &[], &SuiteEncoder),
        Err(sparq_zk_query::Error::Invalid(
            "missing RDF result term".into()
        ))
    );
}

#[test]
fn ordered_subquery_members_are_private_even_with_one_ask_slot() {
    use sparq_zk_query::{
        credential::SuiteEncoder, interp::evaluate, plan_closed::with_row_bounds,
    };
    for (limit, rows) in [(2, 1), (3, 2)] {
        let query = format!(
            "ASK {{ {{ SELECT ?v {{ ?s <urn:p> ?v }} ORDER BY ?v LIMIT {limit} OFFSET 1 }} }}"
        );
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: rows,
        };
        let mut plan = lower(&query, bounds).unwrap();
        if rows == 2 {
            let buckets = vec![rows; plan.nodes().len()];
            plan = with_row_bounds(plan, bounds, &buckets).unwrap();
        }
        for rdf in [
            "<urn:a> <urn:p> <urn:b> .\n",
            "<urn:a> <urn:p> <urn:c> .\n<urn:b> <urn:p> <urn:a> .\n\
             <urn:c> <urn:p> <urn:b> .\n<urn:d> <urn:p> <urn:d> .\n",
        ] {
            let (data, _) = fixture::dataset(rdf);
            let trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
            fixture::assert_engine(&query, rdf, &trace.result);
        }
    }
}

#[test]
fn public_predicates_bound_private_join_members_and_group_keys() {
    use sparq_zk_query::{
        credential::SuiteEncoder, interp::evaluate, plan::Operator, plan_closed::ClosedOperator,
    };
    let bounds = Bounds {
        rows_per_table: 2,
        ..SMALL
    };
    // Disjoint predicates can split eight triples four and four. A self
    // join can use all eight on both sides. HAVING sees every group even
    // when the released table is empty.
    for (left, right, keys, members, groups) in [
        ("<urn:p>", "<urn:q>", "?g", 16, 4),
        ("<urn:p>", "<urn:q>", "?x", 16, 4),
        ("<urn:p>", "<urn:q>", "?g ?x", 16, 16),
        ("<urn:p>", "<urn:p>", "?g", 64, 8),
        ("?a", "?b", "?g ?x", 64, 64),
    ] {
        let query = format!(
            "SELECT {keys} (COUNT(*) AS ?n) {{ ?s {left} ?g . ?s {right} ?x }}
             GROUP BY {keys} HAVING (COUNT(*) > 8)"
        );
        let rdf = (0..8)
            .map(|i| {
                let p = if left != right && i >= 4 { "q" } else { "p" };
                format!("<urn:s> <urn:{p}> <urn:o{i}> .\n")
            })
            .collect::<String>();
        let plan = lower(&query, bounds).unwrap();
        let (data, _) = fixture::dataset(&rdf);
        let trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
        fixture::assert_engine(&query, &rdf, &trace.result);
        let (index, input) = plan
            .nodes()
            .iter()
            .enumerate()
            .find_map(|(i, n)| match n.operator {
                Operator::Closed(ClosedOperator::Group { input, .. }) => Some((i, input as usize)),
                _ => None,
            })
            .unwrap();
        assert_eq!(trace.tables[input].rows.len(), members, "{query}");
        assert_eq!(trace.tables[index].rows.len(), groups, "{query}");
        assert_eq!(
            plan.nodes()[input].output.capacity as usize,
            members,
            "{query}"
        );
        assert_eq!(
            plan.nodes()[index].output.capacity as usize,
            groups.max(8),
            "{query}"
        );
    }
}

#[test]
fn expanded_join_pairs_account_for_every_group_member() {
    use sparq_zk_query::{credential::SuiteEncoder, interp::evaluate, witness::prover_toml};
    let query = "SELECT ?g (SUM(?n) AS ?s) (MIN(?n) AS ?lo) (MAX(?n) AS ?hi) {
        ?x <urn:g> ?g ; <urn:n> ?n
    } GROUP BY ?g HAVING (COUNT(*) > 1)";
    let rdf = (0..8).map(|i| format!(
        "<urn:s> <urn:g> <urn:g{i}> .\n<urn:s> <urn:n> \"{i}\"^^<http://www.w3.org/2001/XMLSchema#int> .\n"
    )).collect::<String>();
    let plan = lower(
        query,
        Bounds {
            credentials: 1,
            quads_per_credential: 16,
            rows_per_table: 8,
        },
    )
    .unwrap();
    let (data, _) = fixture::dataset(&rdf);
    let trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
    fixture::assert_engine(query, &rdf, &trace.result);
    let text = prover_toml(&plan, &data, &SuiteEncoder, &trace, [7; 32], [3; 32]).unwrap();
    let pairs = text
        .lines()
        .find(|l| l.starts_with("closed_pairs_"))
        .unwrap();
    let mut pairs: Vec<[u32; 2]> = serde_json::from_str(pairs.split_once('=').unwrap().1).unwrap();
    pairs.sort_unstable();
    let expected: Vec<_> = (0..8).flat_map(|a| (0..8).map(move |b| [a, b])).collect();
    assert_eq!(pairs, expected);
    let mut opened = text.lines().filter(|l| l.starts_with("lexical_"));
    let numbers = opened.next().unwrap();
    assert!(
        opened.next().is_none(),
        "totals and extrema share the source"
    );
    assert_eq!(numbers.matches("lexical_len = ").count(), 16);
    assert_eq!(numbers.matches("bound = true").count(), 8);
}

#[test]
fn a_scan_key_bound_by_the_other_side_keeps_each_matching_row_once() {
    use sparq_zk_query::{credential::SuiteEncoder, interp::evaluate};
    let bounds = Bounds {
        credentials: 4,
        quads_per_credential: 256,
        rows_per_table: 64,
    };
    let query = "SELECT (COUNT(*) AS ?n) {
        ?s <urn:p> <urn:0> . ?s <urn:p> <urn:1> .
        ?s <urn:p> <urn:2> . ?s <urn:p> <urn:3>
    }";
    let plan = lower(query, bounds)
        .unwrap()
        .with_opening_profile(OpeningProfile::Wide);
    let mut rdf = String::new();
    let mut credentials = Vec::new();
    let mut vocabulary = Vec::new();
    for i in 0..bounds.credentials {
        let graph = (0..bounds.quads_per_credential)
            .map(|s| format!("<urn:s{s}> <urn:p> <urn:{i}> .\n"))
            .collect::<String>();
        rdf.push_str(&graph);
        let (data, terms) = fixture::dataset(&graph);
        credentials.extend(data);
        vocabulary.extend(terms);
    }
    let trace = evaluate(&plan, &credentials, &SuiteEncoder).unwrap();
    fixture::assert_engine(query, &rdf, &trace.result);
    generate(&plan).unwrap();

    // A window straddling two key values reads every matching extension
    // from the four credentials, including the rows beyond the window.
    let query = "SELECT ?s { ?s <urn:p> <urn:0> OPTIONAL { ?s <urn:p> ?k } }
                 ORDER BY DESC(?k) ?s LIMIT 64 OFFSET 224";
    let plan = lower(query, bounds)
        .unwrap()
        .with_opening_profile(OpeningProfile::Wide);
    let mut trace = evaluate(&plan, &credentials, &SuiteEncoder).unwrap();
    let answer = trace.release(&plan, &vocabulary, &SuiteEncoder).unwrap();
    fixture::assert_engine_sequence(query, &rdf, &answer);
    assert_eq!(
        answer.encode_for_plan(&plan).unwrap(),
        trace.witness_result(&plan).unwrap()
    );
    generate(&plan).unwrap();

    // A single filter triple joins every value for the matching subject.
    // The other subject shares a value but fails the filter.
    let data = "<urn:a> <urn:p> <urn:1> .\n<urn:a> <urn:p> <urn:2> .\n\
                <urn:b> <urn:p> <urn:1> .\n<urn:a> <urn:ok> <urn:yes> .\n";
    check_private_reductions(
        data,
        &[
            "SELECT (COUNT(*) AS ?n) { ?s <urn:p> ?v . ?s <urn:ok> <urn:yes> }",
            "SELECT (COUNT(*) AS ?n) { ?s <urn:ok> <urn:yes> . ?s <urn:p> ?v }",
            // Dropping a column or matching UNDEF can multiply the left rows.
            "SELECT (COUNT(*) AS ?n) { ?s <urn:p> ?v . { SELECT ?s { ?s <urn:p> ?other } } }",
            "SELECT (COUNT(*) AS ?n) { ?s <urn:p> ?v . VALUES ?s { UNDEF UNDEF } }",
        ],
    );
}

#[test]
fn unrepresentable_join_bags_are_rejected_from_the_public_request() {
    let query = "SELECT (COUNT(*) AS ?n) {
        ?a <urn:p> ?v . ?b <urn:p> ?v . ?c <urn:p> ?v . ?d <urn:p> ?v
    }";
    let small = lower(query, SMALL).unwrap();
    assert_eq!(small.result_schema().capacity, SMALL.rows_per_table);
    assert!(small
        .nodes()
        .iter()
        .any(|node| node.output.capacity == 8u32.pow(4)));
    let large = Bounds {
        credentials: 4,
        quads_per_credential: 256,
        rows_per_table: 64,
    };
    assert!(matches!(
        lower(query, large),
        Err(sparq_zk_query::Error::Capacity(reason)) if reason == "private member rows"
    ));
}

#[test]
fn private_decimal_sum_can_grow_a_leading_zero_before_ordering() {
    use sparq_zk_query::{credential::SuiteEncoder, interp::evaluate, witness::prover_toml};
    let query = "SELECT ?g (SUM(?x) AS ?s) { ?g <urn:p> ?x } GROUP BY ?g ORDER BY ?s LIMIT 1";
    let plan = lower(query, SMALL).unwrap();
    let width = plan.opening_profile().limits().object as usize;
    let text = format!("-.{}1", "0".repeat(width - 3));
    let rdf = format!(
        "<urn:a> <urn:p> \"{text}\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n\
         <urn:b> <urn:p> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n"
    );
    let (data, terms) = fixture::dataset(&rdf);
    let mut trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
    let answer = trace.release(&plan, &terms, &SuiteEncoder).unwrap();
    fixture::assert_engine_sequence(query, &rdf, &answer);
    let witness = prover_toml(&plan, &data, &SuiteEncoder, &trace, [7; 32], [3; 32]).unwrap();
    let keys = witness
        .lines()
        .find(|line| line.starts_with("ordered_"))
        .unwrap();
    assert!(keys.contains(&format!("lexical_len = {}", width + 1)));
}

#[test]
fn integer_values_groups_open_the_same_operands_as_private_groups() {
    use sparq_zk_query::{credential::SuiteEncoder, interp::evaluate, witness::prover_toml};
    for values in ["1 2 2 UNDEF", "UNDEF UNDEF", "-1 0 3", ""] {
        let query = format!(
            "SELECT (SUM(?x) AS ?s) (AVG(?x) AS ?a) (MIN(?x) AS ?lo) (MAX(?x) AS ?hi)
             WHERE {{ VALUES ?x {{ {values} }} }}"
        );
        let plan = lower(&query, SMALL).unwrap();
        let trace = evaluate(&plan, &[], &SuiteEncoder).unwrap();
        // An unbound operand leaves SUM, AVG and MIN without a value.
        let number = "(IF(isNumeric(?x), ?x, \"\"))";
        let expected = query
            .replace("SUM(?x)", &format!("SUM{number}"))
            .replace("AVG(?x)", &format!("IF(COUNT(?x) = 0, 0, AVG{number})"))
            .replace("MIN(?x)", "IF(COUNT(?x) = COUNT(*), MIN(?x), ABS(\"\"))");
        fixture::assert_engine(&expected, "", &trace.result);
        let witness = prover_toml(&plan, &[], &SuiteEncoder, &trace, [7; 32], [3; 32]).unwrap();
        let mut columns = witness.lines().filter(|line| line.starts_with("lexical_"));
        assert!(columns.next().is_some(), "{query}");
        assert!(columns.next().is_none(), "{query}");
    }
}

#[test]
fn grouped_promotion_and_private_windows_match_engine() {
    use sparq_zk_query::{credential::SuiteEncoder, interp::evaluate, witness::prover_toml};
    // Keep the public shape fixed as private operands move between numeric
    // families, exceed the integer range, or invalidate a group's total.
    let query = "SELECT ?g (SUM(?v) AS ?s) (AVG(?v) AS ?a) (MIN(?v) AS ?lo) (MAX(?v) AS ?hi)
                 WHERE { ?g <urn:p> ?v } GROUP BY ?g ORDER BY DESC(?s) ?g LIMIT 2";
    let plan = lower(
        query,
        Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        },
    )
    .unwrap()
    .with_opening_profile(OpeningProfile::Wide);
    let mut widths = None;
    for (a, b) in [
        (("2147483647", "int"), ("0.125", "decimal")),
        (("9223372036854775806", "integer"), ("1", "positiveInteger")),
        (("-0.25", "decimal"), ("3.125", "float")),
        (("1.5", "float"), ("1.25", "double")),
        (("invalid", "integer"), ("4", "long")),
    ] {
        let literal = |(s, dt)| format!(r#""{s}"^^<http://www.w3.org/2001/XMLSchema#{dt}>"#);
        let rdf = format!(
            "<urn:a> <urn:p> {} .\n<urn:a> <urn:p> {} .\n<urn:b> <urn:p> {} .\n<urn:c> <urn:p> {} .\n",
            literal(a), literal(b), literal(("1","integer")), literal(("-2","integer"))
        );
        let (data, terms) = fixture::dataset(&rdf);
        let mut trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
        let answer = trace.release(&plan, &terms, &SuiteEncoder).unwrap();
        fixture::assert_engine_sequence(query, &rdf, &answer);
        assert_eq!(
            answer.encode_for_plan(&plan).unwrap(),
            trace.witness_result(&plan).unwrap()
        );
        let witness = prover_toml(&plan, &data, &SuiteEncoder, &trace, [7; 32], [3; 32]).unwrap();
        let opened = witness
            .lines()
            .filter(|line| line.starts_with("lexical_"))
            .collect::<Vec<_>>();
        assert_eq!(opened.len(), 1, "all four aggregates read the same column");
        let shape = opened[0].matches("lexical_len").count();
        assert_eq!(shape, 4);
        assert_eq!(*widths.get_or_insert(shape), shape);
    }
}

#[test]
fn complete_numeric_ties_agree_as_a_bag_and_slice_canonically() {
    use sparq_zk_query::{answer::Answer, credential::SuiteEncoder, interp::evaluate};
    let rdf = "<urn:a> <urn:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
               <urn:b> <urn:p> \"1.0\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n\
               <urn:c> <urn:p> \"1E0\"^^<http://www.w3.org/2001/XMLSchema#double> .\n";
    let (mut data, terms) = fixture::dataset(rdf);
    let ordered = "SELECT ?s WHERE { ?s <urn:p> ?v } ORDER BY ?v";
    let release = |query: &str, data: &[_]| {
        let plan = lower(query, SMALL).unwrap();
        let mut trace = evaluate(&plan, data, &SuiteEncoder).unwrap();
        if query == ordered {
            // The engine may choose any order within the complete window.
            fixture::assert_engine(query, rdf, &trace.result);
        }
        let Answer::Select { rows, .. } = trace.release(&plan, &terms, &SuiteEncoder).unwrap()
        else {
            unreachable!()
        };
        rows
    };
    let canonical = release(ordered, &data);
    assert_eq!(canonical.len(), 3);
    let subjects = canonical.iter().map(|row| row[0].as_ref().unwrap());
    assert!(subjects
        .map(|t| t.to_string())
        .eq(["<urn:a>", "<urn:b>", "<urn:c>"]));
    for _ in 0..3 {
        data[0].quads.rotate_left(1);
        assert_eq!(release(ordered, &data), canonical);
        let query = format!("{ordered} OFFSET 1 LIMIT 1");
        assert_eq!(release(&query, &data), canonical[1..2]);
    }
}

#[test]
fn concatenation_preserves_the_engine_member_bag_in_canonical_order() {
    use sparq_zk_query::{answer::Answer, credential::SuiteEncoder, interp::evaluate};
    let rdf = "<urn:a> <urn:p> \"z\" .\n<urn:b> <urn:p> \"a\" .\n<urn:c> <urn:p> \"z\" .\n";
    let query = r#"SELECT (GROUP_CONCAT(?v; SEPARATOR="|") AS ?s) WHERE { ?s0 <urn:p> ?v }"#;
    let graph = sparq_core::Graph::load_str(rdf, "ntriples").unwrap();
    let expected = sparq_engine::query(&graph, query).unwrap();
    let (mut data, terms) = fixture::dataset(rdf);
    let plan = lower(query, SMALL).unwrap();
    let members = |rows: &[Vec<Option<oxrdf::Term>>]| {
        assert_eq!(rows.len(), 1);
        let [Some(oxrdf::Term::Literal(value))] = rows[0].as_slice() else {
            panic!("expected a single GROUP_CONCAT literal");
        };
        value
            .value()
            .split('|')
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let mut bag = members(&expected.rows);
    bag.sort();
    for _ in 0..3 {
        data[0].quads.rotate_left(1);
        let mut trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
        let Answer::Select { rows, .. } = trace.release(&plan, &terms, &SuiteEncoder).unwrap()
        else {
            unreachable!()
        };
        assert_eq!(members(&rows), bag);
    }
}
