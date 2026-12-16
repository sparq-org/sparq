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
        .starts_with(b"sparq.noir-query.plan\0\x0f"));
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
fn nested_concat_checks_framed_lengths_before_reading_credentials() {
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 64,
        rows_per_table: 64,
    };
    let mut query = "SELECT (GROUP_CONCAT(?x) AS ?s0) { ?a <urn:p> ?x }".to_owned();
    // A join can replicate the previous string once per matching triple.
    for i in 1..=4 {
        assert!(lower(&query, bounds).is_ok());
        query = format!(
            "SELECT (GROUP_CONCAT(?s{}) AS ?s{i}) {{ {{ {query} }} ?a <urn:p> ?x }}",
            i - 1
        );
    }
    assert!(matches!(
        lower(&query, bounds),
        Err(sparq_zk_query::Error::Capacity(reason)) if reason == "GROUP_CONCAT lexical bytes"
    ));
    // Same query, smaller public member bucket.
    assert!(lower(&query, SMALL).is_ok());
}

#[test]
fn private_read_metadata_width_is_public_and_part_of_the_plan_hash() {
    let query = |size: usize, ch: &str| {
        let dt = ch.repeat(size - 4);
        format!(
            r#"SELECT ?s {{ VALUES (?s ?k) {{ (1 "z"^^<urn:{dt}>) (2 "a") }} }} ORDER BY ?k"#
        )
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
