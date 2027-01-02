#[path = "support/authenticated.rs"]
mod authenticated;
#[path = "support/fixture.rs"]
mod fixture_support;
use sparq_zk_query::{
    capacity::Bounds,
    credential::SuiteEncoder,
    interp::{evaluate, ResultValue},
    lower::lower,
    statement::{Layout, Statement},
    witness::prover_toml_suite_fixture as prover_toml_authenticated,
    Error,
};

const B: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 4,
    rows_per_table: 4,
};

#[test]
fn opening_profile_limits_are_selected_before_private_data() {
    use sparq_zk_query::capacity::OpeningProfile;
    for (length, compact) in [(65, true), (66, false), (137, false), (160, false)] {
        let credential =
            authenticated::sign(&format!("<urn:a> <urn:p> \"{}\" .", "m".repeat(length)), 0);
        assert_eq!(
            credential
                .cells_with_profile(0, OpeningProfile::Solid)
                .is_ok(),
            compact
        );
        assert!(credential
            .cells_with_profile(0, OpeningProfile::Extended)
            .is_ok());
        assert_eq!(
            credential
                .cells_with_profile(0, OpeningProfile::LongObjects)
                .is_ok(),
            length <= 137
        );
    }
    let credential = authenticated::sign(&format!("<urn:{}> <urn:p> <urn:o> .", "r".repeat(61)), 0);
    assert!(
        matches!(credential.cells_with_profile(0, OpeningProfile::Solid),
        Err(Error::Capacity(reason)) if reason == "opening profile lexical bytes")
    );
    assert!(credential
        .cells_with_profile(0, OpeningProfile::Extended)
        .is_ok());
    let credential = authenticated::sign(&format!("<urn:a> <urn:{}> <urn:o> .", "p".repeat(61)), 0);
    assert!(
        matches!(credential.cells_with_profile(0, OpeningProfile::Solid),
        Err(Error::Capacity(reason)) if reason == "opening profile lexical bytes")
    );
    assert!(credential
        .cells_with_profile(0, OpeningProfile::Extended)
        .is_ok());
}

#[test]
fn opening_profile_checks_the_authenticated_verification_method_length() {
    use sparq_zk_query::capacity::OpeningProfile;
    let source = "<urn:a> <urn:p> <urn:o> .";
    let mut credential = authenticated::sign(source, 0);
    let config = authenticated::configuration(&format!("urn:{}", "v".repeat(29)), None);
    credential.credential = sparq_merkle_suite::poseidon::issue(
        source,
        &config,
        &sparq_zk::sig::SecretKey::from_seed(19),
        sparq_merkle_suite::Fr::from(101u64),
    )
    .unwrap();
    assert!(
        matches!(credential.cells_with_profile(0, OpeningProfile::Solid),
        Err(Error::Capacity(reason)) if reason=="opening profile metadata bytes")
    );
    assert!(credential
        .cells_with_profile(0, OpeningProfile::Extended)
        .is_ok());
}

#[test]
fn generated_witness_uses_the_selected_lexical_backing() {
    use sparq_zk_query::capacity::OpeningProfile;
    let data = vec![authenticated::sign(
        &format!("<urn:a> <urn:p> \"{}\" .", "z".repeat(137)),
        0,
    )];
    let compact = lower("ASK {}", B).unwrap();
    let wide = compact
        .clone()
        .with_opening_profile(OpeningProfile::Extended);
    let trace = evaluate(&wide, &[data[0].cells(0).unwrap()], &SuiteEncoder).unwrap();
    assert_eq!(
        prover_toml_authenticated(
            &compact,
            &data,
            &trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root()
        )
        .unwrap_err(),
        Error::Capacity("opening profile lexical bytes".into())
    );
    assert!(prover_toml_authenticated(
        &wide,
        &data,
        &trace,
        [7; 32],
        [3; 32],
        authenticated::issuer_root()
    )
    .is_ok());
}

#[test]
fn suite_credentials_feed_the_same_exact_interpreter_and_public_layout() {
    for case in fixture_support::n0_cases() {
        let bounds = Bounds {
            credentials: case.sources.len() as u32,
            ..B
        };
        let data = case
            .sources
            .iter()
            .enumerate()
            .map(|(i, s)| authenticated::sign(s, i as u64))
            .collect::<Vec<_>>();
        let cells = data
            .iter()
            .enumerate()
            .map(|(i, c)| c.cells(i as u32).unwrap())
            .collect::<Vec<_>>();
        let plan = lower(case.query, bounds).unwrap();
        let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
        if case.name != "slice" {
            fixture_support::assert_engine_with_encoder(
                case.query,
                &case.sources.join("\n"),
                &trace.result,
                &SuiteEncoder,
            );
        }
        let input = prover_toml_authenticated(
            &plan,
            &data,
            &trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root(),
        )
        .unwrap();
        assert!(input.contains("signature_mode = 1\n"));
        assert!(input.contains("credential_proof_0 = "));
        assert!(input.contains("credential_0 = "));
        assert!(!input.contains("credentials = "));
        assert_eq!(
            input,
            prover_toml_authenticated(
                &plan,
                &data,
                &trace,
                [7; 32],
                [3; 32],
                authenticated::issuer_root()
            )
            .unwrap()
        );
        let statement = Statement {
            request_digest: [7; 32],
            input_commitment: sparq_zk_query::credential::dataset_commitment(&data, [3; 32])
                .unwrap(),
            signature_mode: 1,
            result: trace.result,
            result_digest: [0; 32],
        };
        let words = Layout::new(&plan)
            .reconstruct_authenticated(&plan, &statement, authenticated::issuer_root())
            .unwrap();
        let mut wrong = authenticated::issuer_root();
        wrong[31] ^= 1;
        assert_ne!(
            words,
            Layout::new(&plan)
                .reconstruct_authenticated(&plan, &statement, wrong)
                .unwrap()
        );
    }
}

#[test]
fn suite_signature_opening_and_named_admission_guards_are_observable() {
    let valid = authenticated::fixture().remove(0);
    valid.cells(0).unwrap();
    for part in 0..5 {
        let mut changed = valid.clone();
        match part {
            0 => {
                changed.credential.document = changed.credential.document.replace("urn:a", "urn:z")
            }
            1 => changed.credential.salt += sparq_merkle_suite::Fr::from(1u64),
            2 => changed.credential.root += sparq_merkle_suite::Fr::from(1u64),
            3 => changed.credential.count += 1,
            4 => changed.issuer = sparq_zk::sig::SecretKey::from_seed(20).public_key(),
            _ => unreachable!(),
        }
        assert!(changed.cells(0).is_err());
    }
    let mut changed = valid.clone();
    changed.issuer_siblings.pop();
    assert_eq!(
        changed.issuer_root().unwrap_err(),
        Error::Invalid("issuer membership shape".into())
    );
    let named = authenticated::sign("<urn:a> <urn:p> <urn:o> <urn:g> .", 0);
    assert_eq!(
        named.cells(0).unwrap_err(),
        Error::Unsupported("credential named graph".into())
    );
    let long = authenticated::sign(
        &format!(
            "<urn:{}> <urn:p> <urn:o> .",
            "a".repeat(sparq_zk_query::credential::RESOURCE_CAPACITY)
        ),
        0,
    );
    assert_eq!(
        long.cells(0).unwrap_err(),
        Error::Capacity("opened lexical bytes".into())
    );
    let floating = authenticated::sign(
        "<urn:a> <urn:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#double> .",
        0,
    );
    let cells = vec![floating.cells(0).unwrap()];
    assert_eq!(
        evaluate(
            &lower("ASK {?s <urn:p> ?x}", B).unwrap(),
            &cells,
            &SuiteEncoder
        )
        .unwrap()
        .result,
        ResultValue::Ask(true)
    );
    for expr in ["?x = 1", "?x IN (0, 1)", "?x > 0.5", "?x < 2"] {
        let query = format!("ASK {{?s <urn:p> ?x FILTER({expr})}}");
        let plan = lower(&query, B).unwrap();
        assert_eq!(
            evaluate(&plan, &cells, &SuiteEncoder).unwrap().result,
            ResultValue::Ask(true),
            "{query}"
        );
    }
    let query = r#"ASK {?s <urn:p> ?x FILTER(?x >= "2024-01-01Z"^^<http://www.w3.org/2001/XMLSchema#date>)}"#;
    let rdf = r#"<urn:a> <urn:p> "2024-01-01Z"^^<http://www.w3.org/2001/XMLSchema#date> ."#;
    let zoned = authenticated::sign(rdf, 0);
    let trace = sparq_zk_query::interp::evaluate_with_vocabulary(
        &lower(query, B).unwrap(),
        &[zoned.cells(0).unwrap()],
        &SuiteEncoder,
        fixture_support::dataset(rdf).1,
    )
    .unwrap();
    assert_eq!(trace.result, ResultValue::Ask(true));
    fixture_support::assert_engine(query, rdf, &trace.result);
}

#[test]
fn noncompact_ordering_reads_the_spelling_of_a_bound_cell() {
    let rdf =
        r#"<urn:s> <urn:p> "0.0000000000000000001"^^<http://www.w3.org/2001/XMLSchema#decimal> ."#;
    let query = "ASK { ?s <urn:p> ?x FILTER(?x > 0) }";
    let plan = lower(query, B).unwrap();
    let cells = [authenticated::sign(rdf, 0).cells(0).unwrap()];
    // The cell opens its own spelling, with and without a vocabulary.
    let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
    assert_eq!(trace.result, ResultValue::Ask(true));
    let trace = sparq_zk_query::interp::evaluate_with_vocabulary(
        &plan,
        &cells,
        &SuiteEncoder,
        fixture_support::dataset(rdf).1,
    )
    .unwrap();
    assert_eq!(trace.result, ResultValue::Ask(true));
    fixture_support::assert_engine(query, rdf, &trace.result);
}

#[test]
fn date_time_stamp_compares_with_date_time_using_the_signed_lexical() {
    use sparq_zk_query::capacity::OpeningProfile;
    let query = r#"ASK { ?s <urn:p> ?x FILTER(?x < "2025-01-01T00:00:00Z"^^<http://www.w3.org/2001/XMLSchema#dateTime>) }"#;
    let plan = lower(query, B)
        .unwrap()
        .with_opening_profile(OpeningProfile::Wide);
    for date in [
        "2024-01-01T00:00:00Z",
        "2025-01-01T05:45:00.001+05:45",
        "2024-01-01T00:00:00",
        "invalid",
    ] {
        let rdf = format!(
            r#"<urn:s> <urn:p> "{date}"^^<http://www.w3.org/2001/XMLSchema#dateTimeStamp> ."#
        );
        let trace = sparq_zk_query::interp::evaluate_with_vocabulary(
            &plan,
            &[authenticated::sign(&rdf, 0)
                .cells_with_profile(0, OpeningProfile::Wide)
                .unwrap()],
            &SuiteEncoder,
            fixture_support::dataset(&rdf).1,
        )
        .unwrap();
        fixture_support::assert_engine(query, &rdf, &trace.result);
    }
}

fn check_wide_queries(rdf: &str, queries: &[&str]) {
    use sparq_zk_query::{capacity::OpeningProfile, interp::evaluate_with_vocabulary};
    let data = [authenticated::sign(rdf, 0)];
    let cells = [data[0].cells_with_profile(0, OpeningProfile::Wide).unwrap()];
    for pattern in queries {
        let query = format!("PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> {pattern}");
        let plan = lower(&query, B)
            .unwrap()
            .with_opening_profile(OpeningProfile::Wide);
        let trace = evaluate_with_vocabulary(
            &plan,
            &cells,
            &SuiteEncoder,
            fixture_support::dataset(rdf).1,
        )
        .unwrap();
        fixture_support::assert_engine(&query, rdf, &trace.result);
        prover_toml_authenticated(
            &plan,
            &data,
            &trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root(),
        )
        .unwrap();
    }
}

#[test]
fn decimal_comparisons_preserve_the_key_boundary_and_long_tails() {
    // The last representable unit and its successor straddle the key limit.
    let last = "883423532389192164791648750371459257913741948437809479.060803100646309887";
    let first_large = "883423532389192164791648750371459257913741948437809479.060803100646309888";
    let rdf = format!(
        r#"<urn:a> <urn:p> "+000{last}00"^^<http://www.w3.org/2001/XMLSchema#decimal> .
<urn:b> <urn:p> "{first_large}"^^<http://www.w3.org/2001/XMLSchema#decimal> .
<urn:c> <urn:p> "-0.00000000000000000101"^^<http://www.w3.org/2001/XMLSchema#decimal> .
<urn:d> <urn:p> "{}"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
        "9".repeat(96)
    );
    check_wide_queries(
        &rdf,
        &[
            &format!(r#"SELECT ?s {{ ?s <urn:p> ?x FILTER(?x > "{last}"^^xsd:decimal) }}"#),
            "SELECT ?s { ?s <urn:p> ?x FILTER(?x < -0.000000000000000001) }",
        ],
    );
}

#[test]
fn floating_round_matches_the_engine_at_half_and_its_neighbors() {
    for (datatype, below, negative) in [
        ("float", "0.49999997", "-0.50000006"),
        ("double", "0.49999999999999994", "-0.5000000000000001"),
    ] {
        let values = [below, "-0.5", negative, "2.5"];
        let rdf = values
            .iter()
            .enumerate()
            .map(|(i, x)| {
                format!(
                    r#"<urn:s{i}> <urn:p> "{x}"^^<http://www.w3.org/2001/XMLSchema#{datatype}> ."#
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        check_wide_queries(
            &rdf,
            &["SELECT ?s ?r { ?s <urn:p> ?x BIND(ROUND(?x) AS ?y) BIND(xsd:string(?y) AS ?r) }"],
        );
    }
}

#[test]
fn promoted_decimal_membership_distinguishes_float_underflow() {
    let rdf = format!(
        r#"<urn:a> <urn:p> "0.{}1"^^<http://www.w3.org/2001/XMLSchema#decimal> .
<urn:b> <urn:p> "0.{}1"^^<http://www.w3.org/2001/XMLSchema#decimal> ."#,
        "0".repeat(69),
        "0".repeat(72)
    );
    check_wide_queries(
        &rdf,
        &[
            "SELECT ?s { ?s <urn:p> ?x FILTER(?x = 1e-73) }",
            "SELECT ?s { ?s <urn:p> ?x FILTER(?x IN (1e-70, 0)) }",
            r#"SELECT ?s { ?s <urn:p> ?x FILTER(?x = "0"^^xsd:float) }"#,
        ],
    );
}

#[test]
fn sample_aliases_pin_the_lexical_width_before_the_scan() {
    let stamp = format!(
        r#""2024-01-01T00:00:00.{}1Z"^^xsd:dateTimeStamp"#,
        "0".repeat(300)
    );
    let instant = r#""2024-01-01T00:00:00Z"^^xsd:dateTime"#;
    let group =
        format!("{{ SELECT (SAMPLE(?x) AS ?m) {{ ?s <urn:p> ?o VALUES ?x {{ {stamp} }} }} }}");
    let queries = [
        format!("ASK {{ {group} FILTER(?m = {instant}) }}"),
        format!("ASK {{ {group} FILTER(?m IN ({instant})) }}"),
        format!("SELECT ?e {{ {group} BIND(?m = {instant} AS ?e) }}"),
        format!("SELECT ?m {{ {group} VALUES ?m {{ UNDEF }} FILTER(?m != {instant}) }}"),
    ];
    for query in &queries {
        let hash = |q: &str| {
            lower(
                &format!("PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> {q}"),
                B,
            )
            .unwrap()
            .hash()
        };
        assert_ne!(
            hash(query),
            hash(&query.replace(&"0".repeat(300), "")),
            "{query}"
        );
    }
    for rdf in ["<urn:a> <urn:p> <urn:b> .", "<urn:a> <urn:q> <urn:b> ."] {
        check_wide_queries(rdf, &queries.each_ref().map(String::as_str));
    }
}

#[test]
fn stamps_compare_by_instant_in_filters_lists_and_captures() {
    let rdf = r#"<urn:a> <urn:ts> "2024-01-01T00:00:00Z"^^<http://www.w3.org/2001/XMLSchema#dateTimeStamp> .
<urn:a> <urn:ts2> "2024-01-01T01:00:00+01:00"^^<http://www.w3.org/2001/XMLSchema#dateTimeStamp> .
<urn:a> <urn:q> <urn:b> .
<urn:c> <urn:q> <urn:b> ."#;
    check_wide_queries(
        rdf,
        &[
            r#"SELECT ?s { ?s <urn:ts> ?x FILTER(?x = "2024-01-01T00:00:00Z"^^xsd:dateTime) }"#,
            r#"SELECT ?s { ?s <urn:ts> ?x FILTER(?x != "2030-01-01T00:00:00Z"^^xsd:dateTime) }"#,
            "SELECT ?s { ?s <urn:ts> ?x . ?s <urn:ts2> ?y FILTER(?x = ?y) }",
            r#"SELECT ?s { ?s <urn:ts> ?x FILTER(?x IN ("2024-01-01T00:00:00Z"^^xsd:dateTime)) }"#,
            r#"SELECT ?s { ?s <urn:q> ?o FILTER NOT EXISTS {
            ?s <urn:ts> ?x FILTER(?x = "2024-01-01T00:00:00Z"^^xsd:dateTime) } }"#,
            r#"SELECT ?s { ?s <urn:ts> ?x FILTER EXISTS {
            ?s <urn:q> ?o FILTER(?x IN ("bad","2024-01-01T01:00:00+01:00"^^xsd:dateTime)) } }"#,
            r#"SELECT ?s { ?s <urn:ts> ?x FILTER("2024-01-01T01:00:00+01:00"^^xsd:dateTimeStamp = ?x) }"#,
            r#"SELECT ?s { ?s <urn:ts> ?x FILTER("2024-01-01T00:00:00.000Z"^^xsd:dateTime = ?x) }"#,
            r#"SELECT ?s { ?s <urn:ts> ?x FILTER(?x IN ("2024-01-01T01:00:00+01:00"^^xsd:dateTimeStamp)) }"#,
        ],
    );
}

#[test]
fn stamps_require_a_timezone_and_preserve_fractional_order() {
    let rdf = r#"<urn:a> <urn:ts> "2024-01-01T00:00:00"^^<http://www.w3.org/2001/XMLSchema#dateTimeStamp> .
<urn:b> <urn:ts> "2024-01-01T00:00:00.0001Z"^^<http://www.w3.org/2001/XMLSchema#dateTimeStamp> .
<urn:c> <urn:ts> "invalid"^^<http://www.w3.org/2001/XMLSchema#dateTimeStamp> ."#;
    check_wide_queries(
        rdf,
        &[
            r#"SELECT ?s { ?s <urn:ts> ?x FILTER(?x != "2024-01-01T00:00:00Z"^^xsd:dateTime) }"#,
            r#"SELECT ?s { ?s <urn:ts> ?x FILTER(?x NOT IN ("2024-01-01T00:00:00Z"^^xsd:dateTime)) }"#,
            r#"SELECT ?s { ?s <urn:ts> ?x FILTER(?x = "2024-01-01T00:00:00.00010Z"^^xsd:dateTime) }"#,
            r#"SELECT ?s { ?s <urn:ts> ?x FILTER(?x <= "2024-01-01T00:00:00.0001Z"^^xsd:dateTimeStamp) }"#,
        ],
    );
}

#[test]
fn public_stamp_comparisons_open_the_correct_lexicals() {
    check_wide_queries(
        "<urn:a> <urn:q> <urn:b> .",
        &[
            r#"SELECT ?x { VALUES ?x { "2024-01-01T00:00:00Z"^^xsd:dateTimeStamp }
            FILTER(?x = "2024-01-01T00:00:00Z"^^xsd:dateTimeStamp) }"#,
            r#"SELECT ?x { VALUES (?x ?y) { ("2024-01-01T00:00:00Z"^^xsd:dateTimeStamp
            "2025-01-01T00:00:00Z"^^xsd:dateTime) } FILTER(?x < ?y) }"#,
            r#"SELECT ?x { VALUES (?x ?y) { ("2024-01-01T00:00:00Z"^^xsd:dateTimeStamp
            "2024-01-01T01:00:00+01:00"^^xsd:dateTime) } FILTER(?y = ?x) }"#,
            r#"SELECT ?x { VALUES ?x { "2024-01-01T00:00:00Z"^^xsd:dateTimeStamp }
            FILTER(?x IN ("2024-01-01T05:45:00+05:45"^^xsd:dateTime)) }"#,
        ],
    );
}

#[test]
fn per_credential_limits_are_checked_before_the_result_and_bind_the_statement() {
    let bounds = Bounds {
        credentials: 4,
        quads_per_credential: 64,
        ..B
    };
    let plan = lower("ASK {}", bounds)
        .unwrap()
        .with_credential_quad_bounds(&[1, 8, 16, 64])
        .unwrap();
    let credentials = authenticated::fixture();
    let cells = vec![credentials[0].cells(0).unwrap()];
    assert_eq!(
        evaluate(&plan, &cells, &SuiteEncoder).unwrap_err(),
        Error::Capacity("per-credential quad count".into())
    );
    let statement = Statement {
        request_digest: [7; 32],
        input_commitment: [0; 32],
        signature_mode: 1,
        result: ResultValue::Ask(true),
        result_digest: [0; 32],
    };
    let other = plan
        .clone()
        .with_credential_quad_bounds(&[2, 8, 16, 64])
        .unwrap();
    assert_eq!(plan.hash(), other.hash());
    let layout = Layout::new(&plan);
    assert_ne!(
        layout
            .reconstruct_authenticated(&plan, &statement, authenticated::issuer_root())
            .unwrap(),
        layout
            .reconstruct_authenticated(&other, &statement, authenticated::issuer_root())
            .unwrap()
    );
}

#[test]
fn suite_value_keys_and_public_truth_values() {
    use sparq_zk_query::interp::EncodeTerm;
    let integer = oxrdf::Literal::new_typed_literal(
        "0",
        oxrdf::NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#integer"),
    );
    assert_eq!(
        sparq_zk_query::statement::hex(SuiteEncoder.encode(&integer.into()).unwrap().key),
        "0x0001800000000000000000000000000000000000000000000000000000000000"
    );
    for literal in ["0", "false", "\"\""] {
        let plan = lower(&format!("ASK {{VALUES ?x {{{literal}}} FILTER(?x)}}"), B).unwrap();
        assert_eq!(
            evaluate(&plan, &[], &SuiteEncoder).unwrap().result,
            ResultValue::Ask(false)
        );
    }
    for text in [r#""word"@en"#, r#"""@en"#] {
        let query = format!("ASK {{VALUES ?x {{{text}}} FILTER(?x)}}");
        let plan = lower(&query, B).unwrap();
        // A language-tagged string has no truth value. The engine reads its text.
        assert_eq!(
            evaluate(&plan, &[], &SuiteEncoder).unwrap().result,
            ResultValue::Ask(false),
            "{query}"
        );
    }
}

#[test]
fn credentials_cannot_supply_the_method_issuer_assertion() {
    let credential = authenticated::sign(
        "<urn:s> <https://w3id.org/sparq/vcq#verifiedIssuer> <urn:issuer> .",
        0,
    );
    assert_eq!(
        credential.cells(0).unwrap_err(),
        Error::Excluded("credential verifiedIssuer assertion".into())
    );
    let reserved = sparq_zk_query::credential::VERIFIED_ISSUERS;
    let credential = authenticated::sign(&format!("<urn:s> <urn:p> <urn:o> <{reserved}> ."), 0);
    assert_eq!(
        credential.cells(0).unwrap_err(),
        Error::Unsupported("credential named graph".into())
    );
}

#[test]
fn signed_dataset_derives_each_issuer_from_its_authorized_identity_method_and_key() {
    use oxrdf::{NamedNode, Term};
    use sparq_zk_query::{
        credential::{assemble_issuer_dataset, Credential, VERIFIED_ISSUER, VERIFIED_ISSUERS},
        envelope_policy::TrustMember,
        interp::EncodeTerm,
    };
    let sign = |document: &str, method: &str, seed: u64| {
        let key = sparq_zk::sig::SecretKey::from_seed(seed);
        Credential {
            credential: sparq_merkle_suite::poseidon::issue(
                document,
                &authenticated::configuration(method, None),
                &key,
                sparq_merkle_suite::Fr::from(101u64),
            )
            .unwrap(),
            issuer: key.public_key(),
            issuer_index: 0,
            issuer_siblings: vec![sparq_merkle_suite::Fr::from(0u64); 4],
        }
    };
    let document = |issuer: &str| {
        format!("<urn:credential> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n<urn:credential> <https://www.w3.org/2018/credentials#issuer> <{issuer}> .\n<urn:credential> <https://www.w3.org/2018/credentials#credentialSubject> <urn:subject> .\n<urn:subject> <urn:fact> <urn:value> .\n")
    };
    let trust: Vec<_> = (1..=2)
        .map(|i| TrustMember {
            issuer: NamedNode::new_unchecked(format!("urn:issuer:{i}")),
            verification_method: NamedNode::new_unchecked(format!("urn:method:{i}")),
            key: sparq_zk::sig::SecretKey::from_seed(i).public_key(),
        })
        .collect();
    let credentials = [
        sign(&document("urn:issuer:1"), "urn:method:1", 1),
        sign(&document("urn:issuer:2"), "urn:method:2", 2),
    ];
    for credential in &credentials {
        let (set, index, path) = credential.authorization_path(&trust).unwrap();
        let leaf = sparq_zk_query::envelope_policy::trust_member_digest(
            &credential.trust_member().unwrap(),
        )
        .unwrap();
        let mut node = sparq_zk::field::field_from_hex_str_strict(&format!(
            "0x{}",
            leaf.iter().map(|b| format!("{b:02x}")).collect::<String>()
        ))
        .unwrap();
        for (level, sibling) in path.iter().enumerate() {
            let sibling = sparq_zk::field::field_from_hex_str_strict(&format!(
                "0x{}",
                sibling
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            ))
            .unwrap();
            node = if (index >> level) & 1 == 0 {
                sparq_zk::poseidon2::hash(&[node, sibling])
            } else {
                sparq_zk::poseidon2::hash(&[sibling, node])
            };
        }
        assert_eq!(sparq_zk::field::field_to_be_bytes_32(&node), set.root);
        assert_eq!(path.len(), set.depth as usize);
    }
    let dataset = assemble_issuer_dataset(&credentials, &trust, [7; 32]).unwrap();
    assert_eq!(dataset.credential_counts(), [4, 4]);
    let predicate = SuiteEncoder
        .encode(&Term::NamedNode(NamedNode::new_unchecked(VERIFIED_ISSUER)))
        .unwrap();
    let issuer_graph = SuiteEncoder
        .encode(&NamedNode::new_unchecked(VERIFIED_ISSUERS).into())
        .unwrap();
    for (i, member) in trust.iter().enumerate() {
        let graph = sparq_zk_query::credential::credential_graph([7; 32], i as u32).unwrap();
        let issuer = SuiteEncoder
            .encode(&Term::NamedNode(member.issuer.clone()))
            .unwrap();
        assert!(dataset
            .quads()
            .contains(&[graph, predicate, issuer, issuer_graph]));
        assert_eq!(dataset.quads().iter().filter(|q| q[3] == graph).count(), 4);
    }
    let mut reordered = trust.clone();
    reordered.reverse();
    reordered.push(trust[0].clone());
    assert_eq!(
        dataset,
        assemble_issuer_dataset(&credentials, &reordered, [7; 32]).unwrap()
    );
    let authorization = Error::Invalid("issuer authorization set".into());
    for changed in [
        sign(&document("urn:issuer:2"), "urn:method:1", 1),
        sign(&document("urn:issuer:1"), "urn:method:2", 1),
        sign(&document("urn:issuer:1"), "urn:method:1", 2),
    ] {
        assert_eq!(
            assemble_issuer_dataset(&[changed], &trust, [7; 32]).unwrap_err(),
            authorization
        );
    }
    let rootless = sign("<urn:subject> <urn:fact> <urn:value> .", "urn:method:1", 1);
    let two_roots = sign(&format!("{}<urn:other> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .", document("urn:issuer:1")), "urn:method:1", 1);
    for changed in [rootless, two_roots] {
        assert_eq!(
            assemble_issuer_dataset(&[changed], &trust, [7; 32]).unwrap_err(),
            Error::Invalid("credential root cardinality".into())
        );
    }
    let ambiguous_issuer = sign(
        &format!(
            "{}<urn:credential> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:2> .",
            document("urn:issuer:1")
        ),
        "urn:method:1",
        1,
    );
    let literal_issuer = sign(
        &document("urn:issuer:1").replace("<urn:issuer:1>", "\"urn:issuer:1\""),
        "urn:method:1",
        1,
    );
    for changed in [ambiguous_issuer, literal_issuer] {
        assert_eq!(
            assemble_issuer_dataset(&[changed], &trust, [7; 32]).unwrap_err(),
            Error::Invalid("credential issuer cardinality or kind".into())
        );
    }
    let mut altered = credentials[0].clone();
    altered.credential.document = altered
        .credential
        .document
        .replace("<urn:value>", "<urn:tampered>");
    assert!(assemble_issuer_dataset(&[altered], &trust, [7; 32]).is_err());
    assert_eq!(
        assemble_issuer_dataset(&credentials, &[], [7; 32]).unwrap_err(),
        Error::Invalid("empty policy set".into())
    );
}
#[test]
fn identity_survives_reissuance_reordering_and_key_rotation() {
    use sparq_zk_query::credential::assemble_issuer_dataset;
    let a = "_:a <urn:p> <urn:x> .";
    let b = "_:a <urn:q> <urn:y> .";
    let first = authenticated::canonical_sign(&format!("{a}\n{b}"), 0);
    let reversed = format!("{b}\n{a}").replace("_:a", "_:renamed");
    let reissued = authenticated::canonical_sign(&reversed, 1);
    let rotated = authenticated::canonical_sign_with_key(
        &reversed,
        2,
        "urn:issuer",
        "urn:new-method",
        &sparq_zk::sig::SecretKey::from_seed(27),
    );
    let other = authenticated::canonical_sign(a, 3);
    let trust = [
        first.trust_member().unwrap(),
        rotated.trust_member().unwrap(),
    ];
    for duplicate in [reissued, rotated] {
        assert_eq!(first.credential.document, duplicate.credential.document);
        assert_ne!(
            first.signed_message().unwrap(),
            duplicate.signed_message().unwrap()
        );
        assert_eq!(
            assemble_issuer_dataset(&[first.clone(), other.clone(), duplicate], &trust, [7; 32])
                .unwrap_err(),
            Error::DuplicateCredential
        );
    }
    let dataset = assemble_issuer_dataset(&[first, other], &trust, [7; 32]).unwrap();
    assert_eq!(dataset.credential_counts(), [5, 4]);
}

#[test]
fn presentation_graph_names_use_the_shared_suite_constructor() {
    let first = sparq_zk_query::credential::credential_graph([7; 32], 0).unwrap();
    let other_slot = sparq_zk_query::credential::credential_graph([7; 32], 1).unwrap();
    let other_request = sparq_zk_query::credential::credential_graph([8; 32], 0).unwrap();
    assert_eq!(first.kind, 2);
    assert_eq!(first.scope, 1);
    assert_ne!(first.enc, other_slot.enc);
    assert_ne!(first.enc, other_request.enc);
    assert!(sparq_zk_query::credential::credential_graph([7; 32], u32::MAX).is_err());
}

#[test]
fn method_dataset_keeps_named_copies_and_a_deduplicated_default_merge() {
    use sparq_zk_query::{
        credential::{assemble_dataset, SuiteEncoder, VERIFIED_ISSUER, VERIFIED_ISSUERS},
        interp::{evaluate_dataset, Cell, EncodeTerm, ResultValue},
    };
    let cell = fixture_support::quad(
        &fixture_support::iri("urn:s"),
        &fixture_support::iri("urn:p"),
        &fixture_support::integer(1),
    );
    let credentials = vec![sparq_zk_query::interp::CredentialCells::supplied(vec![cell]); 2];
    let issuers = [
        SuiteEncoder
            .encode(&fixture_support::iri("urn:issuer:a"))
            .unwrap(),
        SuiteEncoder
            .encode(&fixture_support::iri("urn:issuer:b"))
            .unwrap(),
    ];
    let dataset = assemble_dataset(&credentials, &issuers, [7; 32]).unwrap();
    assert_eq!(dataset.credential_counts(), [1, 1]);
    assert_eq!(dataset.quads().len(), 4);
    let issuer_graph = SuiteEncoder
        .encode(&fixture_support::iri(VERIFIED_ISSUERS))
        .unwrap();
    let (assertions, named) = dataset
        .quads()
        .iter()
        .partition::<Vec<&[Cell; 4]>, _>(|q| q[3].same_term(issuer_graph));
    assert_eq!(assertions.len(), 2);
    assert_eq!(named.len(), 2);
    assert_ne!(named[0][3].enc, named[1][3].enc);
    let predicate = SuiteEncoder
        .encode(&fixture_support::iri(VERIFIED_ISSUER))
        .unwrap();
    for (i, q) in assertions.iter().enumerate() {
        assert_eq!(q[0], named[i][3]);
        assert_eq!(q[1], predicate);
        assert_eq!(q[2], issuers[i]);
    }
    let bounds = Bounds {
        credentials: 2,
        quads_per_credential: 4,
        rows_per_table: 4,
    };
    let plan = lower("SELECT ?s ?p ?o WHERE {?s ?p ?o}", bounds).unwrap();
    let ResultValue::Select { rows, .. } = evaluate_dataset(&plan, &dataset, &SuiteEncoder)
        .unwrap()
        .result
    else {
        panic!()
    };
    assert_eq!(rows.len(), 1);
    let mut released = cell[2];
    released.key_class = 0;
    released.key = [0; 32];
    assert_eq!(rows[0], vec![cell[0], cell[1], released]);
    let plan = lower(
        &format!("SELECT ?issuer WHERE {{GRAPH <{VERIFIED_ISSUERS}> {{?g <{VERIFIED_ISSUER}> ?issuer}}}}"),
        bounds,
    )
    .unwrap();
    let ResultValue::Select { rows, .. } = evaluate_dataset(&plan, &dataset, &SuiteEncoder)
        .unwrap()
        .result
    else {
        panic!()
    };
    assert_eq!(rows.len(), 2);
    let actual = rows
        .iter()
        .map(|r| r[0].enc)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(actual, issuers.iter().map(|c| c.enc).collect());
    for (query, expected) in [
        ("ASK { GRAPH ?g {?s <urn:p> ?x} }".to_owned(), true),
        (format!("ASK {{ GRAPH ?scope {{?g <{VERIFIED_ISSUER}> ?issuer}} }}"), true),
        (format!("ASK {{ GRAPH ?g {{?g <{VERIFIED_ISSUER}> ?issuer}} }}"), false),
        (format!("ASK {{?g <{VERIFIED_ISSUER}> ?issuer}}"), false),
        (format!("ASK {{ VALUES ?issuer {{<urn:issuer:a>}} FILTER EXISTS {{GRAPH <{VERIFIED_ISSUERS}> {{?g <{VERIFIED_ISSUER}> ?issuer}}}} }}"), true),
        (format!("ASK {{ VALUES ?issuer {{<urn:issuer:absent>}} FILTER EXISTS {{GRAPH <{VERIFIED_ISSUERS}> {{?g <{VERIFIED_ISSUER}> ?issuer}}}} }}"), false),
    ] {
        let plan = lower(&query, bounds).unwrap();
        assert_eq!(evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap().result,
            ResultValue::Ask(expected), "{query}");
    }
    let narrow = lower(
        "SELECT * { GRAPH ?scope { ?s ?p ?o } }",
        Bounds {
            rows_per_table: 2,
            ..bounds
        },
    )
    .unwrap();
    assert_eq!(
        evaluate_dataset(&narrow, &dataset, &SuiteEncoder).unwrap_err(),
        Error::Capacity("operator output".into())
    );
    let empty = assemble_dataset(&[], &[], [7; 32]).unwrap();
    let plan = lower("SELECT ?g { GRAPH ?g {} }", bounds).unwrap();
    let ResultValue::Select { rows, .. } = evaluate_dataset(&plan, &empty, &SuiteEncoder)
        .unwrap()
        .result
    else {
        panic!()
    };
    assert_eq!(rows, vec![vec![issuer_graph]]);
    let other = assemble_dataset(&credentials, &issuers, [8; 32]).unwrap();
    assert_ne!(dataset.quads()[0][3].enc, other.quads()[0][3].enc);
    assert_eq!(other.credential_counts(), dataset.credential_counts());
    assert!(assemble_dataset(&credentials, &issuers[..1], [7; 32]).is_err());
    let mut invalid = issuers;
    invalid[0] = sparq_zk_query::interp::Cell::default();
    assert!(assemble_dataset(&credentials, &invalid, [7; 32]).is_err());
    let mut collision = credentials.clone();
    collision[0].quads[0][3] = issuer_graph;
    assert_eq!(
        assemble_dataset(&collision, &issuers, [7; 32]).unwrap_err(),
        Error::Unsupported("credential named graph".into())
    );
}

#[test]
fn suite_identity_is_shared_by_sources_parameters_and_released_terms() {
    use oxrdf::{Literal, NamedNode, Term};
    use sparq_zk_query::{answer::Answer, interp::EncodeTerm};
    let terms: Vec<Term> = vec![
        NamedNode::new_unchecked("urn:identity").into(),
        Literal::new_simple_literal("one").into(),
        Literal::new_typed_literal(
            "1",
            NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#integer"),
        )
        .into(),
        Literal::new_typed_literal(
            "01",
            NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#integer"),
        )
        .into(),
        Literal::new_language_tagged_literal("one", "en")
            .unwrap()
            .into(),
    ];
    let mut identities = std::collections::BTreeSet::new();
    for term in terms {
        let encoded = SuiteEncoder.encode(&term).unwrap();
        assert_eq!(
            encoded.enc,
            sparq_merkle_suite::poseidon::field_bytes(
                sparq_merkle_suite::poseidon::term_identity(&term).unwrap()
            )
        );
        assert!(identities.insert(encoded.enc));
        let source = format!("<urn:s> <urn:p> {term} .");
        let credential = authenticated::sign(&source, 0);
        let cells = vec![credential.cells(0).unwrap()];
        assert_eq!(cells[0].quads[0][2], encoded);
        let plan = lower("SELECT ?x WHERE {?s <urn:p> ?x}", B).unwrap();
        let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
        let answer = Answer::release(
            &trace.result,
            &plan,
            std::slice::from_ref(&term),
            &SuiteEncoder,
        )
        .unwrap();
        assert_eq!(
            answer,
            Answer::Select {
                variables: vec!["x".into()],
                rows: vec![vec![Some(term)]]
            }
        );
        assert_eq!(answer.encode(&SuiteEncoder).unwrap(), trace.result);
        let mut statement = Statement {
            request_digest: [7; 32],
            input_commitment: [3; 32],
            signature_mode: 0,
            result: trace.result,
            result_digest: [0; 32],
        };
        assert!(Layout::new(&plan)
            .reconstruct(&plan, &statement, &SuiteEncoder)
            .is_ok());
        let mut class_statement = statement.clone();
        if let ResultValue::Select { rows, .. } = &mut class_statement.result {
            rows[0][0].key_class = 1;
        }
        assert_eq!(
            Layout::new(&plan)
                .reconstruct(&plan, &class_statement, &SuiteEncoder)
                .unwrap_err(),
            Error::Invalid("released value metadata".into())
        );
        if let ResultValue::Select { rows, .. } = &mut statement.result {
            assert_eq!(rows[0][0].key_class, 0);
            assert_eq!(rows[0][0].key, [0; 32]);
            rows[0][0].key = encoded.enc;
        }
        assert_eq!(
            Layout::new(&plan)
                .reconstruct(&plan, &statement, &SuiteEncoder)
                .unwrap_err(),
            Error::Invalid("released value metadata".into())
        );
    }
}

#[test]
fn table_identity_keeps_kind_scope_and_excludes_value_metadata() {
    use sparq_zk_query::interp::Cell;
    let mut a = Cell {
        bound: true,
        kind: 1,
        enc: [7; 32],
        ..Cell::default()
    };
    let mut b = a;
    b.kind = 2;
    assert!(!a.same_term(b));
    a.kind = 2;
    a.scope = 1;
    b.scope = 2;
    assert!(!a.same_term(b));
    b.scope = 1;
    b.key_class = 1;
    b.key = [9; 32];
    assert!(a.same_term(b));
}

#[test]
fn private_value_read_bounds_do_not_restrict_unrelated_source_identity() {
    for literal in [
        format!(
            "\"{}1\"^^<http://www.w3.org/2001/XMLSchema#integer>",
            "0".repeat(32)
        ),
        "\"1\"^^<http://www.w3.org/2001/XMLSchema#long>".into(),
        "\"1\"^^<http://www.w3.org/2001/XMLSchema#float>".into(),
    ] {
        let data = vec![authenticated::sign(
            &format!("<urn:s> <urn:p> {literal} ."),
            0,
        )];
        let cells = vec![data[0].cells(0).unwrap()];
        let identity = lower("ASK {?s <urn:p> ?x}", B).unwrap();
        let trace = evaluate(&identity, &cells, &SuiteEncoder).unwrap();
        assert_eq!(trace.result, ResultValue::Ask(true));
        assert!(prover_toml_authenticated(
            &identity,
            &data,
            &trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root()
        )
        .is_ok());
        let value = lower("ASK {?s <urn:p> ?x FILTER(?x >= 1)}", B).unwrap();
        let trace = evaluate(&value, &cells, &SuiteEncoder).unwrap();
        assert_eq!(trace.result, ResultValue::Ask(true));
        prover_toml_authenticated(
            &value,
            &data,
            &trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root(),
        )
        .unwrap();
    }
}

#[test]
fn canonical_witness_paths_bind_the_signed_member_and_public_depth() {
    use sparq_zk_query::{
        credential::assemble_issuer_dataset, envelope_policy, interp::evaluate_dataset,
        statement::EnvelopeInputs, witness::prover_toml_authenticated_with_envelope,
    };
    let policy = authenticated::canonical_policy();
    let public: EnvelopeInputs = envelope_policy::derive(&policy).unwrap().into();
    let mut credential = authenticated::canonical_fixture().remove(0);
    let (set, index, path) = credential
        .authorization_path(&policy.trust_members)
        .unwrap();
    credential.issuer_index = index as u64;
    credential.issuer_siblings = path
        .into_iter()
        .map(|word| {
            sparq_zk::field::field_from_hex_str_strict(&sparq_zk_query::statement::hex(word))
                .unwrap()
        })
        .collect();
    assert_eq!(
        credential
            .canonical_issuer_root(public.issuer_depth)
            .unwrap(),
        set.root
    );
    let mut wrong = credential.clone();
    wrong.issuer_index = 1;
    assert_eq!(
        wrong.canonical_issuer_root(0).unwrap_err(),
        Error::Invalid("issuer membership shape".into())
    );
    assert_eq!(
        credential.canonical_issuer_root(1).unwrap_err(),
        Error::Invalid("issuer membership shape".into())
    );
    let plan = lower(
        "ASK {}",
        Bounds {
            quads_per_credential: 8,
            ..B
        },
    )
    .unwrap();
    let data = [credential];
    let dataset = assemble_issuer_dataset(&data, &policy.trust_members, [7; 32]).unwrap();
    let trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
    let render = |public: &EnvelopeInputs| {
        prover_toml_authenticated_with_envelope(&plan, &data, &trace, [7; 32], [3; 32], public)
    };
    let witness = render(&public).unwrap();
    assert!(witness.contains("issuer_depth = 0\n"));
    assert_eq!(witness, render(&public).unwrap());
    let mut wrong = public.clone();
    wrong.issuer_root = sparq_zk_query::statement::number(1);
    assert_eq!(
        render(&wrong).unwrap_err(),
        Error::Invalid("issuer membership root".into())
    );
}

/// The credential over `configuration`, signed without the issuance checks.
fn signed_over(
    honest: &sparq_zk_query::credential::Credential,
    configuration: &str,
) -> sparq_zk_query::credential::Credential {
    use oxrdf::{NamedNode, Term};
    use sha2::{Digest, Sha256};
    use sparq_merkle_suite::{metadata, poseidon as suite};
    let quads = sparq_canon::parse_nquads(configuration).unwrap();
    let object = |predicate: &str| {
        let quad = quads.iter().find(|q| q.predicate.as_str() == predicate);
        quad.map(|q| q.object.clone())
    };
    let method = object("https://w3id.org/security#verificationMethod")
        .unwrap_or_else(|| Term::NamedNode(NamedNode::new_unchecked("urn:absent")));
    let created = object("http://purl.org/dc/terms/created");
    let key = metadata::key_cell(&honest.issuer).unwrap();
    let mut credential = honest.clone();
    let c = &mut credential.credential;
    c.proof_config = configuration.to_owned();
    let message = suite::signed_message(
        c.salt,
        c.count,
        c.root,
        &Sha256::digest(configuration).into(),
        metadata::digest(created.as_ref(), &key, &method).unwrap(),
    );
    let signer = sparq_zk::sig::SecretKey::from_seed(19);
    c.signature = sparq_zk::sig::sign_deterministic(&signer, &message);
    credential
}

#[test]
fn signed_configurations_are_checked_before_opening() {
    use sparq_zk_query::{capacity::OpeningProfile, credential::assemble_issuer_dataset};
    const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
    let honest = authenticated::canonical_sign("<urn:a> <urn:p> <urn:o> .", 0);
    let trust = authenticated::canonical_policy().trust_members;
    let opens = |configuration: &str| {
        let credential = signed_over(&honest, configuration);
        let results = [
            credential.metadata().is_ok(),
            credential.signed_message().is_ok(),
            credential
                .cells_with_profile(0, OpeningProfile::Extended)
                .is_ok(),
            credential.trust_member().is_ok(),
            assemble_issuer_dataset(&[credential], &trust, [7; 32]).is_ok(),
        ];
        assert!(results.iter().all(|r| *r == results[0]), "{results:?}");
        results[0]
    };
    let config = |created: &str| authenticated::configuration("urn:method", Some(created));
    let absent = authenticated::configuration("urn:method", None);
    assert!(opens(&absent));
    for created in [
        "2026-12-01T12:00:00Z",
        "2026-12-01T12:00:00+01:00",
        "2026-12-01T12:00:00-00:00",
        "2024-02-29T24:00:00Z",
    ] {
        assert!(opens(&config(created)), "{created}");
    }
    for created in [
        "2026-12-01T12:00:00",
        "2024-02-29T24:00:00",
        "2026-02-29T12:00:00Z",
        "2026-12-01T12:00:00Z05:30",
        "2026-12-01T12:00:00+0100",
        "2026-12-01T12:00:00+14:01",
    ] {
        assert!(!opens(&config(created)), "{created}");
    }
    let zoned = config("2026-12-01T12:00:00Z");
    let typed = |datatype: &str| {
        zoned.replace(
            &format!("^^<{XSD}dateTime>"),
            &format!("^^<{XSD}{datatype}>"),
        )
    };
    for configuration in [
        typed("dateTimeStamp"),
        typed("date"),
        zoned.replace(&format!("^^<{XSD}dateTime>"), ""),
        absent.replace("#assertionMethod>", "#authentication>"),
        absent.replace("_:c14n0", "<urn:proof>"),
        absent
            .lines()
            .filter(|line| !line.contains("#verificationMethod"))
            .map(|line| format!("{line}\n"))
            .collect(),
        sparq_canon::canonicalize_nquads(&format!(
            "{absent}_:c14n0 <https://w3id.org/security#expiration> \"2030-01-01T00:00:00Z\"^^<{XSD}dateTime> .\n"
        ))
        .unwrap(),
    ] {
        assert!(!opens(&configuration), "{configuration}");
    }
}

#[test]
fn post_quantum_members_check_their_configuration() {
    use sparq_merkle_suite::{hbs, mldsa, Fr};
    use sparq_zk_query::credential_pq::PqCredential;
    let source = "<urn:a> <urn:p> <urn:o> .";
    let created = "2026-12-01T12:00:00Z";
    let config = |suite: &str| {
        let method = oxrdf::NamedNode::new_unchecked("urn:method");
        sparq_merkle_suite::configuration(suite, &method, Some(created))
    };
    let mut hbs_key = sparq_zk::hbs::SecretKey::generate(
        sparq_zk::hbs::Params::SUITE,
        Fr::from(19u64),
        17,
        0,
        |_, _, _| Ok(()),
    )
    .unwrap();
    let public = hbs_key.public_key();
    let salt = Fr::from(101u64);
    let text = config(hbs::LMS_POSEIDON2_MERKLE_2026);
    let hash_based = hbs::issue(source, &text, &mut hbs_key, salt).unwrap();
    let mldsa_key = mldsa::signing_key([23; 32]);
    let text = config(mldsa::MLDSA44_POSEIDON2_MERKLE_2026);
    let ml_dsa = mldsa::issue(source, &text, &mldsa_key, salt).unwrap();
    for honest in [
        PqCredential::hash_based(hash_based, public),
        PqCredential::ml_dsa(ml_dsa, mldsa::public_key(&mldsa_key)),
    ] {
        assert!(honest.cells(0).is_ok());
        assert!(honest.metadata().unwrap().created.is_some());
        for (from, to) in [
            (created, "2026-12-01T12:00:00"),
            ("#dateTime>", "#date>"),
            ("#assertionMethod>", "#authentication>"),
            (honest.suite().name(), "schnorr-poseidon2-merkle-2026"),
        ] {
            let mut changed = honest.clone();
            assert!(changed.proof_config.contains(from));
            changed.proof_config = changed.proof_config.replace(from, to);
            for error in [changed.metadata().err(), changed.signed_message().err()] {
                let error = error.unwrap().to_string();
                assert!(error.contains("configuration"), "{to}: {error}");
            }
            assert!(changed.cells(0).is_err(), "{to}");
        }
    }
}

#[test]
fn numeric_tests_keep_validity_separate_from_scalar_capacity() {
    let source = format!(
        r#"<urn:a> <urn:p> "{}"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:b> <urn:p> "not-a-number"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:c> <urn:p> "NaN"^^<http://www.w3.org/2001/XMLSchema#double> .
<urn:d> <urn:p> "9223372036854775807"^^<http://www.w3.org/2001/XMLSchema#long> ."#,
        "9".repeat(65)
    );
    let data = [authenticated::canonical_sign(&source, 0)];
    let policy = authenticated::canonical_policy();
    let public = sparq_zk_query::envelope_policy::derive(&policy)
        .unwrap()
        .into();
    let dataset =
        sparq_zk_query::credential::assemble_issuer_dataset(&data, &policy.trust_members, [7; 32])
            .unwrap();
    for query in [
        "SELECT ?s WHERE { ?s <urn:p> ?x FILTER(isNumeric(?x)) }",
        "SELECT ?s WHERE { ?s <urn:p> ?x FILTER(isNumeric(?x) = true) }",
        "SELECT ?s WHERE { ?s <urn:p> ?x FILTER(isNumeric(?x) IN (true)) }",
        "SELECT ?s WHERE { ?s <urn:p> ?x FILTER(BOUND(?x) && isLiteral(?x)) }",
        "SELECT ?s (isNumeric(?x) AS ?ok) WHERE { ?s <urn:p> ?x }",
    ] {
        let plan = lower(
            query,
            Bounds {
                quads_per_credential: 8,
                ..B
            },
        )
        .unwrap();
        let trace =
            sparq_zk_query::interp::evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
        fixture_support::assert_engine(query, &source, &trace.result);
        sparq_zk_query::witness::prover_toml_authenticated_with_envelope(
            &plan, &data, &trace, [7; 32], [3; 32], &public,
        )
        .unwrap();
    }
}
