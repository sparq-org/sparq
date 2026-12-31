use sparq_zk_query::{
    answer::Answer,
    capacity::Bounds,
    codegen::generate_operator_fixture,
    credential::SuiteEncoder,
    interp::{evaluate, ResultValue},
    lower::lower,
    plan::{GenerationMode, ResultForm},
    statement::Layout,
    Error,
};

const B: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 4,
    rows_per_table: 2,
};

#[test]
fn template_wiring_is_plan_bound_and_independent_of_parser_blank_names() {
    let plan = |template| {
        lower(
            &format!("CONSTRUCT {{ {template} }} WHERE {{ ?s ?p ?o }}"),
            B,
        )
        .unwrap()
    };
    let a = plan("_:a ?p ?s . _:a ?p ?o");
    assert_eq!(a.form(), ResultForm::Construct);
    assert_eq!(Layout::new(&a).rows, 4);
    let renamed = plan("_:other ?p ?s . _:other ?p ?o");
    assert_eq!(a.canonical_bytes(), renamed.canonical_bytes());
    assert_eq!(
        generate_operator_fixture(&a),
        generate_operator_fixture(&renamed)
    );
    for b in [
        plan("_:a ?p ?s . _:b ?p ?o"),
        plan("_:a ?p ?o . _:a ?p ?s"),
        plan("_:a ?p ?s . _:a ?s ?o"),
        plan("_:a ?p ?s"),
        lower("SELECT ?p ?s ?o WHERE { ?s ?p ?o }", B).unwrap(),
    ] {
        for mode in [
            GenerationMode::Operator,
            GenerationMode::Suite,
            GenerationMode::CanonicalEnvelope,
        ] {
            assert_ne!(a.hash_for(mode), b.hash_for(mode));
        }
    }
}

#[test]
fn template_constant_values_are_public_inputs_to_the_same_program() {
    use sparq_zk_query::statement::Statement;
    let plan = |iri| {
        lower(
            &format!("CONSTRUCT {{ <urn:s> <urn:p> <{iri}> }} WHERE {{}}"),
            B,
        )
        .unwrap()
    };
    let a = plan("urn:a");
    let b = plan("urn:b");
    assert_eq!(a.canonical_bytes(), b.canonical_bytes());
    assert_eq!(
        generate_operator_fixture(&a).unwrap(),
        generate_operator_fixture(&b).unwrap()
    );
    // Keep even the request digest and result fixed. Only the parameter changes.
    let statement = Statement {
        request_digest: [1; 32],
        input_commitment: [2; 32],
        signature_mode: 0,
        result: ResultValue::Construct(vec![]),
        result_digest: [0; 32],
    };
    let layout = Layout::new(&a);
    assert_ne!(
        layout.reconstruct(&a, &statement, &SuiteEncoder).unwrap(),
        layout.reconstruct(&b, &statement, &SuiteEncoder).unwrap(),
    );
}

#[test]
fn graph_answer_has_one_canonical_spelling_and_three_columns() {
    let plan = lower("CONSTRUCT { _:n <urn:p> <urn:o> } WHERE {}", B).unwrap();
    let mut trace = evaluate(&plan, &[], &SuiteEncoder).unwrap();
    let answer = trace.release(&plan, &[], &SuiteEncoder).unwrap();
    let canonical = "_:c14n0 <urn:p> <urn:o> .\n";
    assert_eq!(
        answer,
        Answer::Construct {
            ntriples: canonical.into()
        }
    );
    assert_eq!(
        answer.encode_for_plan(&plan).unwrap(),
        trace.witness_result(&plan).unwrap()
    );
    assert_eq!(Layout::new(&plan).variables, 3);
    for ntriples in [
        canonical.replace("c14n0", "x"),
        canonical.repeat(2),
        canonical.trim_end().to_string(),
        "<urn:z> <urn:p> <urn:o> .\n<urn:a> <urn:p> <urn:o> .\n".into(),
        "<urn:s> <urn:p> <urn:o> <urn:g> .\n".into(),
    ] {
        assert!(Answer::Construct { ntriples }
            .encode_for_plan(&plan)
            .is_err());
    }
    assert!(answer
        .encode_for_plan(&lower("ASK {}", B).unwrap())
        .is_err());
    assert!(Answer::Ask(true).encode_for_plan(&plan).is_err());
}

#[test]
fn appendix_a_literal_bytes_are_required_even_without_blank_nodes() {
    for (raw, escape) in [("\u{fffe}", r"\uFFFE"), ("\u{ffff}", r"\uFFFF")] {
        let query = format!(r#"CONSTRUCT {{ <urn:s> <urn:p> "{escape}" }} WHERE {{}}"#);
        let plan = lower(&query, B).unwrap();
        let mut trace = evaluate(&plan, &[], &SuiteEncoder).unwrap();
        let graph = |value| Answer::Construct {
            ntriples: format!("<urn:s> <urn:p> \"{value}\" .\n"),
        };
        assert_eq!(
            trace.release(&plan, &[], &SuiteEncoder).unwrap(),
            graph(escape)
        );
        assert_eq!(
            graph(escape).encode_for_plan(&plan).unwrap(),
            trace.witness_result(&plan).unwrap()
        );
        assert_eq!(
            graph(raw).encode_for_plan(&plan).unwrap_err(),
            Error::Invalid("noncanonical CONSTRUCT answer".into())
        );
    }
}

#[test]
fn appendix_a_escapes_determine_graph_bytes_and_private_blank_labels() {
    for escape in [r"\uFFFE", r"\uFFFF"] {
        let query = format!(
            r#"CONSTRUCT {{ <urn:vc> <urn:claim> _:x, _:y .
                _:x <urn:p> "1" . _:y <urn:p> "{escape}" }} WHERE {{}}"#
        );
        // Hashing the raw characters reverses the order of x and y.
        let expected = format!(
            "<urn:vc> <urn:claim> _:c14n0 .\n<urn:vc> <urn:claim> _:c14n1 .\n\
             _:c14n0 <urn:p> \"1\" .\n_:c14n1 <urn:p> \"{escape}\" .\n"
        );
        let plan = lower(&query, B).unwrap();
        let mut trace = evaluate(&plan, &[], &SuiteEncoder).unwrap();
        let answer = trace.release(&plan, &[], &SuiteEncoder).unwrap();
        fixture_support::assert_engine_graph(&query, "", &answer);
        assert_eq!(answer, Answer::Construct { ntriples: expected });
        assert_eq!(
            answer.encode_for_plan(&plan).unwrap(),
            trace.witness_result(&plan).unwrap()
        );
        let witness = sparq_zk_query::witness::prover_toml(
            &plan,
            &[],
            &SuiteEncoder,
            &trace,
            [1; 32],
            [2; 32],
        )
        .unwrap();
        assert!(witness.contains("graph_labels = [[0, 1], [0, 2], [1, 0], [2, 0],"));
    }
}

#[test]
fn capacity_is_checked_before_dedup_and_never_truncates_the_graph() {
    let template = "<urn:s> <urn:p> <urn:o> . ";
    let query = |count| format!("CONSTRUCT {{ {} }} WHERE {{}}", template.repeat(count));
    // An impossible template must refuse before its variables exhaust the projection width.
    let wide = (0..33)
        .map(|i| format!("<urn:s> <urn:p> ?v{i} . "))
        .collect::<String>();
    assert_eq!(
        lower(&format!("CONSTRUCT {{ {wide} }} WHERE {{}}"), B).unwrap_err(),
        Error::Capacity("CONSTRUCT row-template pairs".into())
    );
    let boundary = lower(&query(32), B).unwrap();
    let rows = vec![4; boundary.nodes().len()];
    assert_eq!(
        sparq_zk_query::plan_closed::with_row_bounds(
            boundary,
            Bounds {
                rows_per_table: 4,
                ..B
            },
            &rows,
        )
        .unwrap_err(),
        Error::Capacity("CONSTRUCT row-template pairs".into())
    );
    assert_eq!(
        lower(&query(33), B).unwrap_err(),
        Error::Capacity("CONSTRUCT row-template pairs".into())
    );
    let plan = lower(
        "CONSTRUCT { <urn:a> <urn:p> ?x . <urn:b> <urn:p> ?x } WHERE { VALUES ?x { 1 2 } }",
        B,
    )
    .unwrap();
    let trace = evaluate(&plan, &[], &SuiteEncoder).unwrap();
    assert!(matches!(trace.result, ResultValue::Construct(rows) if rows.len() == 4));
    let oversized = Answer::Construct {
        ntriples: (0..5)
            .map(|n| format!("<urn:s{n}> <urn:p> <urn:o> .\n"))
            .collect(),
    };
    assert_eq!(
        oversized.encode_for_plan(&plan).unwrap_err(),
        Error::Capacity("CONSTRUCT triples".into())
    );
}

#[test]
fn groups_of_an_ask_match_the_engine() {
    let rdf = "_:a <urn:p> <urn:x> .\n_:a <urn:p> <urn:y> .\n";
    let (data, _) = fixture_support::dataset(rdf);
    for modifiers in [
        "GROUP BY ?s HAVING (COUNT(*) = 2)",
        "GROUP BY ?o HAVING (COUNT(*) = 2)",
        "HAVING (COUNT(*) = 2)",
        "HAVING (COUNT(*) = 0)",
    ] {
        let query = format!("ASK {{ ?s <urn:p> ?o }} {modifiers}");
        let plan = lower(&query, B).unwrap();
        let trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
        fixture_support::assert_engine(&query, rdf, &trace.result);
    }
}

#[test]
fn graph_oracle_preserves_shared_input_blanks_and_template_scope() {
    let rdf = "_:a <urn:p> <urn:x> .\n_:a <urn:p> <urn:y> .\n";
    let (data, vocabulary) = fixture_support::dataset(rdf);
    for query in [
        "CONSTRUCT { _:a <urn:q> ?s . ?s <urn:r> _:a . _:a <urn:v> ?o } WHERE { ?s <urn:p> ?o }",
        "CONSTRUCT { ?s <urn:q> ?v } WHERE { ?s <urn:p> ?o OPTIONAL { ?s <urn:r> ?v } }",
        "CONSTRUCT { _:n <urn:p> _:n } WHERE { ?s <urn:p> ?o } LIMIT 1",
        "CONSTRUCT WHERE { ?s <urn:p> ?o }",
        "CONSTRUCT { _:b <urn:p> ?o } WHERE { ?s <urn:p> ?o } ORDER BY DESC(?o)",
        "CONSTRUCT {} WHERE {}",
        "CONSTRUCT { ?s <urn:q> <urn:g> } WHERE { ?s <urn:p> ?o } GROUP BY ?s",
        "CONSTRUCT { ?o <urn:q> <urn:g> } WHERE { ?s <urn:p> ?o } GROUP BY ?o HAVING (COUNT(?s) > 0)",
        "CONSTRUCT { ?o <urn:q> <urn:g> } WHERE { ?s <urn:p> ?o } GROUP BY ?o HAVING (COUNT(?s) > 1)",
        "CONSTRUCT { <urn:a> <urn:q> <urn:g> } WHERE { ?s <urn:p> ?o } HAVING (COUNT(*) = 2)",
        "CONSTRUCT { <urn:a> <urn:q> <urn:g> } WHERE { ?s <urn:p> ?o } HAVING (COUNT(*) = 1)",
    ] {
        let plan = lower(query, B).unwrap();
        let mut trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
        let answer = trace.release(&plan, &vocabulary, &SuiteEncoder).unwrap();
        fixture_support::assert_engine_graph(query, rdf, &answer);
        assert_eq!(
            answer.encode_for_plan(&plan).unwrap(),
            trace.witness_result(&plan).unwrap()
        );
    }
}

#[path = "support/fixture.rs"]
mod fixture_support;
