use sparq_zk_query::{
    capacity::Bounds,
    lower::lower,
    plan::{Operator, Parameter},
    Error,
};

const BOUNDS: Bounds = Bounds {
    credentials: 2,
    quads_per_credential: 4,
    rows_per_table: 4,
};

#[test]
fn shape_hash_ignores_constant_values_and_variable_names() {
    let a = lower(
        "SELECT ?s WHERE { ?s <urn:p> ?x FILTER(?x >= 3 && ?x < 8) } LIMIT 2",
        BOUNDS,
    )
    .unwrap();
    let b = lower(
        "SELECT ?v WHERE { ?v <urn:q> ?y FILTER(?y >= 4 && ?y < 9) } LIMIT 1",
        BOUNDS,
    )
    .unwrap();
    assert_eq!(a.hash(), b.hash());
    assert_eq!(a.canonical_bytes(), b.canonical_bytes());
    assert_ne!(a.parameters(), b.parameters());
    assert_eq!(a.canonical_bytes(), a.clone().canonical_bytes());
    let c = lower(
        "SELECT DISTINCT ?s WHERE { ?s <urn:p> ?x FILTER(?x >= 3 && ?x < 8) } LIMIT 2",
        BOUNDS,
    )
    .unwrap();
    assert_ne!(a.hash(), c.hash());
    assert_ne!(
        a.hash(),
        lower(
            "SELECT ?s WHERE { ?s <urn:p> ?x FILTER(?x >= 3 && ?x < 8) } LIMIT 2",
            Bounds {
                rows_per_table: 8,
                ..BOUNDS
            }
        )
        .unwrap()
        .hash()
    );
}

#[test]
fn scalar_shape_binds_folded_rdf_results() {
    let first = lower(r#"SELECT (UCASE("alice") AS ?v) {}"#, BOUNDS).unwrap();
    let other = lower(r#"SELECT (UCASE("betty") AS ?v) {}"#, BOUNDS).unwrap();
    assert_ne!(first.hash(), other.hash());
    let equivalent = lower(r#"SELECT (UCASE("Alice") AS ?out) {}"#, BOUNDS).unwrap();
    assert_eq!(first.hash(), equivalent.hash());
}

#[test]
fn values_join_cannot_specialize_a_column_left_open_by_undef() {
    let closed = r#"SELECT (UCASE(?x) AS ?v) { ?s <urn:p> ?x VALUES ?x {"alice" "bob"} }"#;
    let open = closed.replace(r#""bob""#, "UNDEF");
    let closed = lower(closed, BOUNDS).unwrap();
    let open = lower(&open, BOUNDS).unwrap();
    assert_ne!(open.hash(), closed.hash());
    let alice = Parameter::Term(oxrdf::Literal::new_simple_literal("ALICE").into());
    assert!(closed.parameters().contains(&alice));
    assert!(!open.parameters().contains(&alice));
}

#[test]
fn private_iri_binds_base_and_shares_uri_alias() {
    let query = "BASE <urn:a/> SELECT (IRI(?x) AS ?i) { ?s <urn:p> ?x }";
    let iri = lower(query, BOUNDS).unwrap();
    let uri = lower(&query.replace("IRI(", "URI("), BOUNDS).unwrap();
    let changed = lower(&query.replace("urn:a/", "urn:b/"), BOUNDS).unwrap();
    assert_eq!(iri.hash(), uri.hash());
    assert_ne!(iri.hash(), changed.hash());
}

#[test]
fn private_arithmetic_binds_constants_and_operator_order() {
    let hash = |expr: &str| {
        let query = format!("ASK {{ ?s <urn:p> ?x FILTER({expr}) }}");
        lower(&query, BOUNDS).unwrap().hash()
    };
    let original = hash("?x - 2 - 1 = 2");
    assert_ne!(original, hash("?x - 3 - 1 = 2"));
    assert_ne!(original, hash("?x - (2 - 1) = 2"));
    assert_ne!(original, hash("?x - 2 + 1 = 2"));
    assert_ne!(hash("?x IN (1 / 0, 1)"), hash("?x IN (1 / 0, 2)"));
}

#[test]
fn aggregate_if_uses_one_set_of_condition_parameters() {
    let plan = lower(
        "SELECT (SUM(IF(?x / 3 > 1, ?x, 0)) AS ?t)
                (AVG(DISTINCT IF(?x / 3 > 1, ?x, 0)) AS ?a) { ?s <urn:p> ?x }",
        BOUNDS,
    )
    .unwrap();
    for n in [1, 3] {
        let parameter = Parameter::Term(oxrdf::Literal::from(n).into());
        assert_eq!(
            plan.parameters()
                .iter()
                .filter(|p| **p == parameter)
                .count(),
            1
        );
    }
}

#[test]
fn plan_has_topological_inputs_and_parameterized_values_and_slice() {
    let p=lower("SELECT DISTINCT ?s WHERE { ?s <urn:p> ?x . ?s <urn:q> ?y VALUES ?x {1 2} FILTER(?x IN (1,2)) } LIMIT 1 OFFSET 2",BOUNDS).unwrap();
    for (i, n) in p.nodes().iter().enumerate() {
        for id in n.operator.inputs() {
            assert!((id as usize) < i);
        }
    }
    assert!(p
        .nodes()
        .iter()
        .any(|n| matches!(n.operator, Operator::Join(..))));
    assert!(p.parameters().contains(&Parameter::Index(2)));
    assert!(p.parameters().contains(&Parameter::Index(1)));
    assert_eq!(p.result_schema().variables.len(), 1);
}

#[test]
fn public_bounds_select_buckets_and_private_counts_only_refuse() {
    assert_eq!(
        Bounds {
            rows_per_table: 3,
            ..BOUNDS
        }
        .capacity()
        .unwrap(),
        BOUNDS.capacity().unwrap()
    );
    assert!(BOUNDS.check_credentials(&[0, 4]).is_ok());
    assert!(matches!(
        BOUNDS.check_credentials(&[5]),
        Err(Error::Capacity(_))
    ));
    assert!(matches!(
        BOUNDS.check_credentials(&[0, 0, 0]),
        Err(Error::Capacity(_))
    ));
    for b in [
        Bounds {
            credentials: 0,
            ..BOUNDS
        },
        Bounds {
            credentials: 5,
            ..BOUNDS
        },
        Bounds {
            rows_per_table: 65,
            ..BOUNDS
        },
        Bounds {
            quads_per_credential: 257,
            ..BOUNDS
        },
    ] {
        assert!(matches!(b.capacity(), Err(Error::Capacity(_))));
    }
}

#[test]
fn solid_credential_and_quad_buckets_are_public_and_bounded() {
    for quads in [4, 8, 16, 32, 64, 128, 256] {
        let bounds = Bounds {
            credentials: 4,
            quads_per_credential: quads,
            rows_per_table: 4,
        };
        let capacity = bounds.capacity().unwrap();
        assert_eq!(capacity.credentials, 4);
        assert_eq!(capacity.quads_per_credential, quads);
        assert!(bounds.check_credentials(&[quads as usize; 4]).is_ok());
        assert!(bounds.check_credentials(&[quads as usize + 1]).is_err());
        assert!(bounds.check_credentials(&[0; 5]).is_err());
    }
    assert!(Bounds {
        quads_per_credential: 257,
        ..BOUNDS
    }
    .capacity()
    .is_err());
}

#[test]
fn scalar_profile_reaches_the_public_limits_without_enlarging_small_plans() {
    use sparq_zk_query::capacity::OpeningProfile;
    let query = "SELECT (BOUND(?x) AS ?v) WHERE { ?s <urn:p> ?x }";
    let bounds = Bounds {
        credentials: 4,
        quads_per_credential: 256,
        rows_per_table: 64,
    };
    let plan = lower(query, bounds).unwrap();
    let wide = plan.clone().with_opening_profile(OpeningProfile::Wide);
    assert_ne!(wide.hash(), plan.hash());
    assert_eq!(wide.capacity().rows_per_table, 64);
    assert_eq!(wide.credential_quad_capacities(), vec![256; 4]);
    sparq_zk_query::codegen::generate(&wide).unwrap();
    assert_eq!(
        lower(query, BOUNDS).unwrap().capacity(),
        BOUNDS.capacity().unwrap()
    );
}

#[test]
fn exclusions_and_stage_refusals_are_named() {
    // Exercise check_exclusions through the public lowering path, including nested calls.
    for (query, name, permanent) in [
        ("SELECT * FROM <urn:g> WHERE {?s ?p ?o}", "FROM", true),
        (
            "SELECT * FROM NAMED <urn:g> WHERE {?s ?p ?o}",
            "FROM NAMED",
            true,
        ),
        ("DESCRIBE <urn:s>", "DESCRIBE", true),
        (
            "INSERT DATA { <urn:s> <urn:p> <urn:o> }",
            "SPARQL Update",
            true,
        ),
        ("ASK { SERVICE <urn:s> {?s ?p ?o} }", "SERVICE", true),
        ("SELECT (NOW() AS ?x) WHERE {}", "NOW", true),
        ("SELECT (RAND() AS ?x) WHERE {}", "RAND", true),
        ("SELECT (UUID() AS ?x) WHERE {}", "UUID", true),
        ("SELECT (STRUUID() AS ?x) WHERE {}", "STRUUID", true),
        ("SELECT (BNODE() AS ?x) WHERE {}", "BNODE", true),
        (r#"ASK {FILTER(MD5("x")="y")}"#, "MD5", false),
        (
            "SELECT * WHERE {?s ?p ?o} ORDER BY STR(?s) LIMIT 1",
            "ORDER BY expression",
            false,
        ),
    ] {
        let e = lower(query, BOUNDS).unwrap_err();
        assert_eq!(
            e,
            if permanent {
                Error::Excluded(name.into())
            } else {
                Error::Unsupported(name.into())
            },
            "{query}"
        );
        assert!(e.to_string().contains(name));
    }
    assert!(matches!(lower("SELECT", BOUNDS), Err(Error::Parse(_))));
}

#[test]
fn rdf12_terms_are_refused_in_values_patterns_and_expressions() {
    for query in [
        "SELECT ?x WHERE {VALUES ?x {<<( <urn:s> <urn:p> <urn:o> )>>}}",
        "SELECT * WHERE {<urn:s> <urn:p> <<( <urn:a> <urn:b> <urn:c> )>>}",
        "SELECT * WHERE {{} MINUS {VALUES ?x {<<( <urn:s> <urn:p> <urn:o> )>>}}}",
        "SELECT * WHERE {{} MINUS {<urn:s> <urn:p> <<( <urn:a> <urn:b> <urn:c> )>>}}",
    ] {
        assert_eq!(
            lower(query, BOUNDS).unwrap_err(),
            Error::Excluded("triple term".into()),
            "{query}"
        );
    }
    assert_eq!(
        lower(
            "SELECT (TRIPLE(<urn:s>,<urn:p>,<urn:o>) AS ?x) WHERE {}",
            BOUNDS
        )
        .unwrap_err(),
        Error::Excluded("TRIPLE".into())
    );
    for query in [
        "SELECT ?x WHERE {VALUES ?x {\"abc\"@en--ltr}}",
        "ASK {FILTER(\"abc\"@en--rtl)}",
        "SELECT * WHERE {?s <urn:p> \"abc\"@en--ltr}",
    ] {
        assert_eq!(
            lower(query, BOUNDS).unwrap_err(),
            Error::Unsupported("directional literal".into()),
            "{query}"
        );
    }
}

#[test]
fn claims_and_medications_keep_distinct_verifier_selected_row_buckets() {
    let query = "SELECT ?s WHERE {?s <urn:claim:date> ?date FILTER(?date >= 1)}";
    let claims = lower(
        query,
        Bounds {
            credentials: 2,
            quads_per_credential: 64,
            rows_per_table: 16,
        },
    )
    .unwrap();
    let medications = lower(
        query,
        Bounds {
            credentials: 2,
            quads_per_credential: 64,
            rows_per_table: 32,
        },
    )
    .unwrap();
    assert_eq!(claims.capacity().rows_per_table, 16);
    assert_eq!(medications.capacity().rows_per_table, 32);
    assert_ne!(claims.hash(), medications.hash());
    assert!(claims.nodes().iter().all(|n| n.output.capacity <= 16));
    let cells = (0..17)
        .map(|i| {
            use sparq_zk_query::interp::EncodeTerm;
            let encode = |term: oxrdf::Term| {
                sparq_zk_query::credential::SuiteEncoder
                    .encode(&term)
                    .unwrap()
            };
            [
                encode(
                    oxrdf::NamedNode::new(format!("urn:claim:{i}"))
                        .unwrap()
                        .into(),
                ),
                encode(oxrdf::NamedNode::new_unchecked("urn:claim:date").into()),
                encode(oxrdf::Literal::from(1).into()),
                Default::default(),
            ]
        })
        .collect::<Vec<_>>();
    let mut data = [sparq_zk_query::interp::CredentialCells::supplied(
        cells[..16].to_vec(),
    )];
    assert!(sparq_zk_query::interp::evaluate(
        &claims,
        &data,
        &sparq_zk_query::credential::SuiteEncoder
    )
    .is_ok());
    data[0].quads = cells;
    assert_eq!(
        sparq_zk_query::interp::evaluate(&claims, &data, &sparq_zk_query::credential::SuiteEncoder)
            .unwrap_err(),
        sparq_zk_query::Error::Capacity("operator output".into())
    );
}

#[test]
fn closed_optional_and_subqueries_are_admitted() {
    for query in [
        "ASK {OPTIONAL {?s ?p ?o}}",
        "SELECT ?x WHERE {{SELECT ?x WHERE {VALUES ?x {1}}}}",
    ] {
        lower(query, BOUNDS).unwrap();
    }
}

#[test]
fn optional_envelope_consumers_are_part_of_circuit_identity() {
    use sparq_zk_query::plan::EnvelopeFeatures;
    let base = lower("ASK {}", BOUNDS).unwrap();
    assert_eq!(base.envelope_features(), EnvelopeFeatures::default());
    let mut hashes = std::collections::BTreeSet::new();
    for mask in 0..16 {
        let features = EnvelopeFeatures {
            holder: mask & 1 != 0,
            status: mask & 2 != 0,
            validity: mask & 4 != 0,
            freshness: mask & 8 != 0,
        };
        assert_eq!(features.mask(), mask);
        let plan = base.clone().with_envelope_features(features);
        assert!(
            hashes.insert(plan.hash()),
            "consumer selection reused another key"
        );
        assert_eq!(plan.canonical_bytes(), plan.clone().canonical_bytes());
    }
}

#[test]
fn compact_optional_bounds_pin_the_exists_capture_hash() {
    use sparq_zk_query::{plan::GenerationMode, statement::hex};
    let plan = lower(
        "ASK { VALUES ?i { <urn:other> } FILTER EXISTS {
           { SELECT ?g WHERE { ?g <urn:issuerOf> ?i } }
         } }",
        Bounds {
            credentials: 1,
            quads_per_credential: 16,
            rows_per_table: 4,
        },
    )
    .unwrap();
    assert_eq!(
        hex(plan.hash_for(GenerationMode::Operator)),
        "0xb784e1c5bb8776c6f73f4bd70182ef4f2c2dfc0790b15b75248dd896b5faf875"
    );
}

#[test]
fn plan_capability_bytes_are_stable() {
    let prefix = b"sparq.noir-query.plan\0";
    // A public term can enlarge a read even without any scalar operation.
    let wide = format!(
        r#"ASK {{ VALUES ?x {{ "{}" }} FILTER(?x < "z") }}"#,
        "a".repeat(66)
    );
    for (query, expected) in [
        ("ASK {}", &[18, 0, 0, 0, 0][..]),
        (wide.as_str(), &[18, 2, 0, 0, 0]),
        (
            "SELECT (UCASE(?x) AS ?v) { ?s <urn:p> ?x }",
            &[18, 13, 0, 0, 0],
        ),
        (
            "SELECT (ABS(?x) AS ?v) { ?s <urn:p> ?x }",
            &[18, 21, 0, 0, 0],
        ),
        (
            "SELECT (UCASE(?x) AS ?u) (ABS(?x) AS ?v) { ?s <urn:p> ?x }",
            &[18, 29, 0, 0, 0],
        ),
        (
            "SELECT (SUM(?x) AS ?v) { ?s <urn:p> ?x }",
            &[18, 53, 24, 0, 0],
        ),
        (
            "SELECT (SUM(?x + 1) AS ?v) { ?s <urn:p> ?x }",
            &[18, 183, 24, 0, 0],
        ),
        (
            "ASK { ?s <urn:p> ?x FILTER(?x + 2 = 7) }",
            &[18, 71, 0, 0, 0],
        ),
    ] {
        let bytes = lower(query, BOUNDS).unwrap().canonical_bytes();
        let payload = bytes.strip_prefix(prefix).expect("plan domain");
        assert_eq!(&payload[..expected.len()], expected, "{query}");
    }
}

/// Full encodings pin the default releases and the order of every extended
/// header field, including member bounds and per-column lexical dimensions.
#[test]
fn stored_operator_bytes_cover_default_and_combined_features() {
    use sparq_zk_query::plan::GenerationMode;
    use std::fmt::Write;
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 2,
    };
    let mode = GenerationMode::Operator;
    for (query, expected) in [
        (
            "SELECT ?x WHERE { ?s <urn:p> ?x }",
            concat!(
                "73706172712e6e6f69722d71756572792e706c616e0012000000000000000000000000000000000000000000",
                "0000000000000000000001000000040000000200000004000000400000004100000020000000290000000100",
                "0000200000002000000004000000000001000000010000000002000000020000000002000000000000000100",
                "000009000000000001000000000001000000020000000001000000010000000400000000",
            ),
        ),
        (
            "SELECT ?x WHERE { ?s <urn:p> ?x } ORDER BY ?x",
            concat!(
                "73706172712e6e6f69722d71756572792e706c616e0012000000000000000000000000000000000000010000",
                "0000000000000000000000000000000100000004000000020000000400000040000000410000002000000029",
                "0000000100000020000000200000000400000000000100000001000000000200000002000000000200000000",
                "0000000100000009000000000001000000000001000000020000000001000000010000000400000000",
            ),
        ),
        (
            "SELECT (ABS(?x) AS ?a) { ?s <urn:p> ?x } ORDER BY ?x LIMIT 1",
            concat!(
                "73706172712e6e6f69722d71756572792e706c616e001215090000d5bfd129e8fcd6ea921f73933d94b928ed",
                "0396854b7ad644c66b8c2ad497a2690000000002000000000000000100000001000000010000000200000001",
                "0000000100000041000000400000001000000002000000ffffffff6b00000040000000100000000000000000",
                "0000000000000000000001000000040000000200000004000000400000004100000020000000290000000100",
                "0000200000002000000004000000000002000000030000000001010300000004000000000200000000000000",
                "0100000009000000000001000000000001000000040000000003000000000000000100000002000000081900",
                "000014000000000100000002000000074e01000000000001000000020000000101000000020000000a010000",
                "0001000000020000000000000100000002000000",
            ),
        ),
        (
            "SELECT ?s (SUM(?x + 1) AS ?v) (GROUP_CONCAT(?x) AS ?g) { ?s <urn:p> ?x } GROUP BY ?s",
            concat!(
                "73706172712e6e6f69722d71756572792e706c616e0012b71a0000d5bfd129e8fcd6ea921f73933d94b928ed",
                "0396854b7ad644c66b8c2ad497a26901000000010000002f0000002231225e5e3c687474703a2f2f7777772e",
                "77332e6f72672f323030312f584d4c536368656d6123696e74656765723e0200000000000000010000000100",
                "0000010000000300000001000000010000004100000040000000100000000200000002000000440000004000",
                "00001000000003000000ffffffff410000004000000010000000000000000000000000000000000000010000",
                "0004000000020000000400000040000000410000002000000029000000010000002000000020000000040000",
                "0000000600000002000000000007000000040000000002000000000000000100000009000000000001000000",
                "0000010000000400000000030000000000000001000000020000000820000000140000000001000000020000",
                "00074602000000000001000000000101000000010200000000020000000000000004000000081d0000000b01",
                "00000001000000000000000100000004000000c2010200000000000200000000030000000000000004000000",
                "050000000b010000000200000001000000000000000100000000010000002002000000000400000000000000",
                "040000000500000006000000080f000000030300000006000000000400000000020000000005000000000000",
                "0004000000050000000600000007000000080f00000003040000000700000000050000000002000000000300",
                "00000000000006000000070000000405000000",
            ),
        ),
        (
            "SELECT (UCASE(?x) AS ?v) { ?s <urn:p> ?x }",
            concat!(
                "73706172712e6e6f69722d71756572792e706c616e00120d0000005e079b37d17399ae3e22b2ae1963c60c2e",
                "754f20e131c002c23fc2c84f71f38d0000000000000000010000000100000001000000410000004000000010",
                "0000000000000000000000000000000000000100000004000000020000000400000040000000410000002000",
                "0000290000000100000020000000200000000400000000000200000001000000000300000002000000000200",
                "0000000000000100000009000000000001000000000001000000020000000003000000000000000100000002",
                "0000000819000000140000000001000000020000000740010000000000010000000200000000010000000200",
                "00000401000000",
            ),
        ),
    ] {
        let plan = lower(query, bounds).unwrap();
        let bytes = plan.canonical_bytes_for(mode);
        let mut actual = String::new();
        for byte in &bytes {
            write!(&mut actual, "{byte:02x}").unwrap();
        }
        assert_eq!(actual, expected, "{query}");
        let offset = b"sparq.noir-query.plan\0".len();
        assert_eq!(bytes[offset], 18);
        for bit in 0..32 {
            let mut altered = bytes.clone();
            altered[offset + 1 + bit / 8] ^= 1 << (bit % 8);
            assert!(!plan.recognizes_shape(mode, &altered), "{query}, bit {bit}");
        }
    }
}

#[test]
fn worked_plan_example_matches_the_specification() {
    use std::fmt::Write;
    let plan = lower(
        "SELECT DISTINCT ?x WHERE { ?x <http://example.org/age> ?y FILTER(?y * 2 > 40) }",
        Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        },
    )
    .unwrap();
    let mut bytes = String::new();
    for byte in plan.canonical_bytes() {
        write!(&mut bytes, "{byte:02x}").unwrap();
    }
    let expected = concat!(
        "73706172712e6e6f69722d71756572792e706c616e00124708000002000000010000002f0000002232225e5e",
        "3c687474703a2f2f7777772e77332e6f72672f323030312f584d4c536368656d6123696e74656765723e0200",
        "000030000000223430225e5e3c687474703a2f2f7777772e77332e6f72672f323030312f584d4c536368656d",
        "6123696e74656765723e05000000000000000100000001000000010000000200000001000000030000000100",
        "0000040000000100000001000000010000000100000041000000400000001000000001000000000000000000",
        "0000000002010000000400000002000000040000004000000041000000200000002900000001000000200000",
        "0020000000040000000000050000000300000000000006000000040000000002000000000000000100000009",
        "0000000000010000000000010000000400000000030000000000000001000000020000000835000000140000",
        "0000010000000200000007580200000000000100000001030748020000000000010000000001010000000100",
        "0102000000010400000000030000000000000001000000020000000301000000000002000000040000000002",
        "0000000000000001000000040200000004000000000100000000000000040300000002000000000100000000",
        "0000000504000000",
    );
    assert_eq!(bytes, expected);
    assert_eq!(
        sparq_zk_query::statement::hex(plan.hash()),
        "0x128778bc091cd896b177c575fd1906f151e27e53a81d7ffd41867e36b7c94dbe"
    );
}

#[test]
fn per_slot_quad_limits_round_up_through_32() {
    let bounds = Bounds {
        credentials: 4,
        quads_per_credential: 33,
        rows_per_table: 2,
    };
    let plan = lower("ASK {}", bounds)
        .unwrap()
        .with_credential_quad_bounds(&[16, 17, 32, 33])
        .unwrap();
    assert_eq!(plan.credential_quad_capacities(), vec![16, 32, 32, 64]);
}

#[test]
fn in_list_capacity_is_encoded_only_in_filter_expressions() {
    // Table 3 uses the same expression inside Filter and BindBoolean,
    // with the list capacity present only for the former.
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 2,
    };
    for (query, expected) in [
        (
            "SELECT DISTINCT ?s WHERE { ?s <urn:p> ?x FILTER(?x IN (1,2)) }",
            "0xc7e89066117fc34a518b6cf3a1f2270b1429fb49b57de068113a4de865a2f0bc",
        ),
        (
            "SELECT DISTINCT ?s (?x IN (1, 2) AS ?y) WHERE { ?s <urn:p> ?x }",
            "0xb26921be3737e205d737ddfd6405a2f7200122a1adcba47e9c8ff27eb44e3b79",
        ),
    ] {
        let plan = lower(query, bounds).unwrap();
        assert_eq!(
            sparq_zk_query::statement::hex(plan.hash()),
            expected,
            "{query}"
        );
    }
}
