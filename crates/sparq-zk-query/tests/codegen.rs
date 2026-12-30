use sparq_zk_query::{
    capacity::{Bounds, OpeningProfile},
    codegen::generate,
    lower::lower,
};
const B: Bounds = Bounds {
    credentials: 2,
    quads_per_credential: 4,
    rows_per_table: 4,
};

#[test]
fn scan_hints_follow_the_dataset_layout_in_each_generation_mode() {
    use sparq_zk_query::codegen::{generate_operator_fixture, generate_suite_fixture};
    let plan = lower(
        "ASK {?s <urn:p> ?o}",
        Bounds {
            quads_per_credential: 8,
            ..B
        },
    )
    .unwrap()
    .with_credential_quad_bounds(&[4, 8])
    .unwrap();
    for (package, dataset_capacity) in [
        (generate_operator_fixture(&plan).unwrap(), 16),
        (generate_suite_fixture(&plan).unwrap(), 12),
        (generate(&plan).unwrap(), 14),
    ] {
        let source = &package.files[&format!("{}/src/main.nr", package.name)];
        assert!(source.contains(&format!("target_0: [u32; {dataset_capacity}]")));
        assert!(source.contains("source_0: [u32; 4]"));
        assert!(source.contains("t0, target_0, source_0);"));
        assert!(!source.contains("target_0: pub"));
        assert!(!source.contains("source_0: pub"));
    }
    let plan = lower("ASK {}", B).unwrap();
    let package = generate(&plan).unwrap();
    let source = &package.files[&format!("{}/src/main.nr", package.name)];
    assert!(!source.contains("target_"));
    assert!(!source.contains("source_"));
}

#[test]
fn canonical_generation_keeps_fixture_issuer_profiles_explicit() {
    let plan = sparq_zk_query::credential_graphs::lower("ASK {}", B).unwrap();
    let plan = sparq_zk_query::credential_graphs::bind_issuer_registry(
        plan,
        &[(
            oxrdf::NamedNode::new_unchecked("urn:issuer"),
            sparq_zk::sig::SecretKey::from_seed(19).public_key(),
        )],
    )
    .unwrap();
    assert!(matches!(
        generate(&plan),
        Err(sparq_zk_query::Error::Unsupported(_))
    ));
    assert!(sparq_zk_query::codegen::generate_operator_fixture(&plan).is_ok());
}

#[test]
fn supplied_cell_generation_needs_only_a_plan() {
    use sparq_zk_query::codegen;

    let plan = lower("ASK {}", B).unwrap();
    let package = codegen::generate_operator_fixture(&plan).unwrap();
    assert!(package
        .files
        .contains_key(&format!("{}/src/main.nr", package.name)));
}

#[test]
fn exact_targets_use_the_authenticated_named_view() {
    for (query, credentials, quads, rows, slots) in [
        (
            include_str!("fixtures/solid_paths/insurance-count.rq"),
            2,
            64,
            4,
            vec![16, 64],
        ),
        (
            include_str!("fixtures/solid_paths/insurance-closed.rq"),
            2,
            64,
            16,
            vec![16, 64],
        ),
        (
            include_str!("fixtures/solid_paths/trial-eligibility.rq"),
            1,
            64,
            32,
            vec![64],
        ),
        (
            include_str!("fixtures/solid_paths/recycled-min.rq"),
            4,
            16,
            4,
            vec![16; 4],
        ),
        (
            include_str!("fixtures/solid_paths/recycled-sum.rq"),
            4,
            16,
            4,
            vec![16; 4],
        ),
        (
            include_str!("fixtures/solid_paths/recycled-having.rq"),
            4,
            16,
            4,
            vec![16; 4],
        ),
    ] {
        let plan = lower(
            query,
            Bounds {
                credentials,
                quads_per_credential: quads,
                rows_per_table: rows,
            },
        )
        .unwrap()
        .with_credential_quad_bounds(&slots)
        .unwrap();
        let package = generate(&plan).unwrap();
        let source = &package.files[&format!("{}/src/main.nr", package.name)];
        assert!(source.contains("let closed_named_dataset = ops_core::named_view("));
        assert!(source.contains("ops_closed_dataset::graph_scan_bound("));
        assert!(!source.contains("ops_closed_issuer_standin"));
        assert!(!source.contains("ops_closed_dataset::request_graphs("));
        assert!(!source.contains("ops_closed_dataset::default_graph"));
        assert!(!source.contains("assert("));
        assert!(!source.contains("for "));
    }
}

#[test]
fn generation_is_byte_identical_and_constants_are_inputs() {
    let a = lower(
        "SELECT DISTINCT ?s WHERE {?s <urn:p> ?x FILTER(?x >= 1 && ?x < 3)} LIMIT 1",
        B,
    )
    .unwrap();
    let b = lower(
        "SELECT DISTINCT ?v WHERE {?v <urn:q> ?y FILTER(?y >= 2 && ?y < 4)} LIMIT 2",
        B,
    )
    .unwrap();
    assert_eq!(generate(&a).unwrap(), generate(&a).unwrap());
    assert_eq!(generate(&a).unwrap(), generate(&b).unwrap());
    let package = generate(&a).unwrap();
    let source = &package.files[&format!("{}/src/main.nr", package.name)];
    for op in ["scan", "filter", "project", "distinct", "slice", "select"] {
        assert!(
            source.contains(&format!("ops_core::{op}("))
                || source.contains(&format!("ops_core::{op}::<")),
            "{op}"
        );
    }
    assert!(source.contains("ops_core_statement::check_policy("));
    assert!(source.contains("core::ops_core_envelope::open_slot"));
    assert!(!source.contains("urn:p"));
    assert!(!source.contains("assert("));
    assert!(!source.contains("for "));
    assert!(!source.contains("if "));
}

#[test]
fn join_values_membership_and_ask_are_gadget_calls() {
    let p = lower(
        "ASK {?s <urn:p> ?x . ?s <urn:q> ?y VALUES ?x {1 UNDEF} FILTER(?x IN (1,2))}",
        B,
    )
    .unwrap();
    let p = generate(&p).unwrap();
    let source = &p.files[&format!("{}/src/main.nr", p.name)];
    // UNDEF leaves the VALUES column unbound, so that join compares its cells.
    assert_eq!(source.matches("core::ops_closed_join::join(").count(), 1);
    assert_eq!(
        source.matches("core::ops_closed_join::join_bound(").count(),
        1
    );
    assert_eq!(source.matches("closed_pairs_").count(), 4);
    for op in ["values", "ask"] {
        assert!(source.contains(&format!("ops_core::{op}(")));
    }
    assert!(source.contains("ops_core_expr::evaluate_opened("));
    assert!(source.contains("ops_core_reads::check_profiled("));
    assert_eq!(p.files.len(), 3);
}

#[test]
fn committed_smoke_package_is_exactly_generated_with_its_original_manifest() {
    let plan = lower(
        "ASK {}",
        Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        },
    )
    .unwrap();
    let package = generate(&plan).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../zk/noir-query/fixtures/generated_smoke");
    for (path, expected) in package.files {
        assert_eq!(std::fs::read_to_string(root.join(path)).unwrap(), expected);
    }
    assert_eq!(
        root.join("zk").canonicalize().unwrap(),
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../zk")
            .canonicalize()
            .unwrap()
    );
}

#[test]
fn source_identity_binding_uses_authenticated_identity_and_consumer_checks() {
    for query in [
        "ASK {?s <urn:p> 1}",
        "SELECT ?s WHERE {?s <urn:p> ?x}",
        "ASK {?s <urn:p> ?x . ?s <urn:q> ?x}",
    ] {
        let package = generate(&lower(query, B).unwrap()).unwrap();
        let source = &package.files[&format!("{}/src/main.nr", package.name)];
        assert!(source.contains("open_slot_selected::<4,2,0,0,0,0>"));
        assert!(!source.contains("ops_core_reads::check_profiled("));
    }
    let package = generate(&lower("ASK {}", B).unwrap()).unwrap();
    let source = &package.files[&format!("{}/src/main.nr", package.name)];
    assert!(source.contains("open_slot_selected::<4,2,0,0,0,0>"));
}

#[test]
fn expression_reads_cover_the_entire_consumer_input_before_filtering() {
    let plan = lower(
        "SELECT ?s WHERE {?s <urn:p> ?x FILTER(?x >= 1 && ?x <= 9)}",
        Bounds {
            credentials: 1,
            quads_per_credential: 64,
            rows_per_table: 32,
        },
    )
    .unwrap();
    let package = generate(&plan).unwrap();
    let source = &package.files[&format!("{}/src/main.nr", package.name)];
    let (i, input) = plan
        .nodes()
        .iter()
        .enumerate()
        .find_map(|(i, node)| {
            if let sparq_zk_query::plan::Operator::Filter(input, _) = node.operator {
                Some((i, input))
            } else {
                None
            }
        })
        .unwrap();
    assert!(source.contains(&format!(
        "reads_{i}: [[core::suite_entry::BoundedTermOpening<65, 64, 16>; 1]; 32]"
    )));
    let check = source
        .find(&format!(
            // Integer constants admit only the comparable numeric datatypes.
            "core::ops_core_reads::check_profiled(t{input}, reads_{i}, [1], [6], parameters);"
        ))
        .unwrap();
    let eval = source.find(&format!("let predicate_{i} =")).unwrap();
    let filter = source.find(&format!("ops_core::filter(t{input},")).unwrap();
    assert!(check < eval && eval < filter);
    assert!(source.contains("open_slot_selected::<64,1,0,0,0,0>"));
    assert!(!source.contains("source_index"));
}

#[test]
fn absent_expression_variables_stay_unbound_without_read_witnesses() {
    let plan = lower("ASK { FILTER(?absent > 1) }", B).unwrap();
    let package = generate(&plan).unwrap();
    let source = &package.files[&format!("{}/src/main.nr", package.name)];
    assert!(!source.contains("ops_core_reads::check_profiled("));
    assert!(!source.contains("reads_"));
    assert!(source.contains("ops_core_expr::evaluate_indexed("));
}

#[test]
fn heterogeneous_credential_buckets_are_shape_and_their_limits_are_public_inputs() {
    let b = Bounds {
        credentials: 4,
        quads_per_credential: 64,
        rows_per_table: 4,
    };
    let a = lower("ASK {}", b)
        .unwrap()
        .with_credential_quad_bounds(&[8, 16, 64, 8])
        .unwrap();
    let same = lower("ASK {}", b)
        .unwrap()
        .with_credential_quad_bounds(&[7, 15, 63, 5])
        .unwrap();
    let other = lower("ASK {}", b)
        .unwrap()
        .with_credential_quad_bounds(&[16, 8, 64, 8])
        .unwrap();
    assert_eq!(a.hash(), same.hash());
    assert_eq!(generate(&a).unwrap(), generate(&same).unwrap());
    assert_ne!(a.hash(), other.hash());
    assert_eq!(a.credential_quad_capacities(), vec![8, 16, 64, 8]);
    let p = generate(&a).unwrap();
    let source = &p.files[&format!("{}/src/main.nr", p.name)];
    assert!(source.contains("QuadOpening; 8]"));
    assert!(source.contains("BoundedCredentialProof<16>"));
    assert!(source.contains("BoundedCredentialProof<64>"));
    for token in ["assert(", "for ", "if "] {
        assert!(!source.contains(token));
    }
    assert!(a.clone().with_credential_quad_bounds(&[8, 16]).is_err());
    assert!(a.with_credential_quad_bounds(&[0, 16, 64, 8]).is_err());
}

#[test]
fn public_constant_lists_and_rule_values_do_not_change_the_program_shape() {
    let mut reference = None;
    for length in 0..=sparq_zk_query::plan::IN_CAPACITY {
        let members = (0..length)
            .map(|i| format!("\"medicine-{i}\""))
            .collect::<Vec<_>>()
            .join(",");
        let query=format!("SELECT ?s WHERE {{ ?g <urn:issuer-predicate:{length}> <urn:issuer:{length}> . ?s <urn:n:{length}> ?n . ?s <urn:date:{length}> ?d . ?s <urn:med:{length}> ?m . FILTER(?n >= {length} && ?d >= \"2026-11-13\"^^<http://www.w3.org/2001/XMLSchema#date> && ?m IN ({members})) }}");
        let plan = lower(&query, B).unwrap();
        let current = (plan.hash(), generate(&plan).unwrap());
        if let Some(reference) = &reference {
            assert_eq!(&current, reference);
        } else {
            reference = Some(current);
        }
    }
    let members = (0..=sparq_zk_query::plan::IN_CAPACITY)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(
        lower(
            &format!("ASK {{?s <urn:p> ?x FILTER(?x IN ({members}))}}"),
            B
        )
        .unwrap_err(),
        sparq_zk_query::Error::Capacity("IN list".into())
    );
}

#[test]
fn verifier_selects_opening_profile_and_one_index_binding_per_slot() {
    let compact = lower("ASK {}", B).unwrap();
    let long = compact
        .clone()
        .with_opening_profile(OpeningProfile::LongObjects);
    assert_ne!(compact.hash(), long.hash());
    let p = generate(&long).unwrap();
    assert!(
        p.files[&format!("{}/src/main.nr", p.name)].contains("open_slot_selected::<4,2,0,0,0,0>")
    );
    let wide = compact
        .clone()
        .with_opening_profile(OpeningProfile::Extended);
    assert_ne!(compact.hash(), wide.hash());
    let package = generate(&wide).unwrap();
    let source = &package.files[&format!("{}/src/main.nr", package.name)];
    assert!(source.contains("open_slot_selected::<4,2,0,0,0,0>"));
    for i in 0..2 {
        assert_eq!(
            source
                .matches(&format!("let credential_index_{i}: u32 = {i};"))
                .count(),
            1
        );
        assert_eq!(
            source
                .matches(&format!("let (opened_{i}, issuer_{i}, used_{i})="))
                .count(),
            1
        );
        assert!(source.contains(&format!(
            "credential_quad_bounds[{i}],credential_index_{i},request_digest"
        )));
    }
    let changed = lower("ASK {}", B)
        .unwrap()
        .with_opening_profile(OpeningProfile::Extended);
    assert_eq!(wide.hash(), changed.hash());
    assert_eq!(generate(&wide).unwrap(), generate(&changed).unwrap());
}

#[test]
fn optional_consumers_select_gadgets_without_changing_public_layout() {
    use sparq_zk_query::{plan::EnvelopeFeatures, statement::Layout};
    let base = lower("ASK {}", B).unwrap();
    let layout = Layout::new(&base).declarations_authenticated();
    for mask in 0..16 {
        let features = EnvelopeFeatures {
            holder: mask & 1 != 0,
            status: mask & 2 != 0,
            validity: mask & 4 != 0,
            freshness: mask & 8 != 0,
        };
        let plan = base.clone().with_envelope_features(features);
        let package = generate(&plan).unwrap();
        let source = &package.files[&format!("{}/src/main.nr", package.name)];
        let flags = format!(
            "{},{},{},{}",
            u8::from(features.holder),
            u8::from(features.status),
            u8::from(features.validity),
            u8::from(features.freshness)
        );
        assert!(source.contains(&format!("select_policy::<{flags}>")));
        assert_eq!(source.matches("open_slot_selected::<").count(), 2);
        assert_eq!(source.matches("check_selected_holders::<").count(), 1);
        assert_eq!(Layout::new(&plan).declarations_authenticated(), layout);
        assert!(!source.contains("assert("));
        assert!(!source.contains("for "));
    }
}

#[test]
fn status_slot_count_matches_the_noir_consumer() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../zk/noir-query/core/src/ops_core_envelope.nr"),
    )
    .unwrap();
    let expected = format!(
        "pub global STATUS_SLOTS:u32={};",
        sparq_zk_query::plan::STATUS_SLOTS
    );
    assert!(source.contains(&expected), "{expected}");
}

#[test]
fn only_opened_constants_can_change_read_dimensions() {
    use sparq_zk_query::codegen::{generate_operator_fixture, generate_suite_fixture};
    for compile in [generate, generate_operator_fixture, generate_suite_fixture] {
        let program = |query: String| {
            let plan = lower(&query, B).unwrap();
            compile(&plan).unwrap()
        };
        let read = |n| {
            program(format!(
                r#"ASK {{ VALUES ?x {{ "{}" }} FILTER(?x < "z") }}"#,
                "a".repeat(n)
            ))
        };
        assert_ne!(read(1).name, read(66).name);
        let graph = |n| {
            program(format!(
                r#"SELECT ?x {{ VALUES ?x {{ "{}" }} FILTER EXISTS {{
                    GRAPH ?g {{ VALUES ?v {{ 1 }} FILTER(?x < "z") }} }} }}"#,
                "a".repeat(n)
            ))
        };
        assert_ne!(graph(1).name, graph(66).name);
        for pattern in [
            r#"ASK { ?s <urn:ID> ?x FILTER(?x < "z") }"#,
            r#"ASK { VALUES (?x ?unused) { ("a" "ID") } FILTER(?x < "z") }"#,
            r#"ASK { VALUES ?unused { "ID" } BIND("z" AS ?x) FILTER(?x < "a") }"#,
        ] {
            let short = program(pattern.replace("ID", "b"));
            let long = program(pattern.replace("ID", &"b".repeat(80)));
            assert_eq!(short.name, long.name, "{pattern}");
            assert_eq!(short.files, long.files, "{pattern}");
        }
    }
}

/// Admitted corpus plans with the same hash generate identical source in every mode.
#[test]
fn equal_plan_hashes_generate_identical_programs() {
    use sparq_zk_query::codegen::{generate_operator_fixture, generate_suite_fixture};
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../zk/sparql-evaluator/fixtures/conformance/cases.json");
    let corpus: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(cases).unwrap()).unwrap();
    let mut queries: Vec<String> = corpus["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["query"].as_str().unwrap().to_owned())
        .collect();
    // One shape with a constant of every class, plus same-class variants.
    for (constant, _) in CONSTANTS {
        queries.push(compared(constant));
        queries.push(format!(
            "SELECT ?s WHERE {{?s <urn:p> ?x FILTER(?x IN ({constant}, {constant}))}}"
        ));
    }
    let mut programs = std::collections::BTreeMap::new();
    for rows_per_table in [3, B.rows_per_table, 5, 6] {
        let bounds = Bounds {
            rows_per_table,
            ..B
        };
        let mut plans = 0;
        for query in &queries {
            let Ok(plan) = lower(query, bounds) else {
                continue;
            };
            plans += 1;
            let packages = [
                generate(&plan),
                generate_suite_fixture(&plan),
                generate_operator_fixture(&plan),
            ];
            for package in packages.into_iter().flatten() {
                let (first, files) = programs
                    .entry(package.name)
                    .or_insert_with(|| (query, package.files.clone()));
                assert_eq!(
                    *files, package.files,
                    "{first} and {query} share a plan hash at row limit {rows_per_table}"
                );
            }
        }
        assert!(
            plans > 50,
            "only {plans} corpus plans lowered for row limit {rows_per_table}"
        );
    }
}

/// Compared constants, each with the class the generator reads from it.
const CONSTANTS: &[(&str, sparq_zk_query::plan::ConstantClass)] = {
    use sparq_zk_query::plan::ConstantClass::*;
    &[
        ("<urn:o>", NonLiteral),
        ("<urn:other>", NonLiteral),
        ("18", Numeric),
        ("19", Numeric),
        ("1.5", Numeric),
        (
            "\"2026-01-01\"^^<http://www.w3.org/2001/XMLSchema#date>",
            Date,
        ),
        (
            "\"2027-02-02\"^^<http://www.w3.org/2001/XMLSchema#date>",
            Date,
        ),
        (
            "\"2026-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime>",
            DateTime,
        ),
        ("true", Boolean),
        ("false", Boolean),
        ("\"a\"", String),
        ("\"b\"", String),
        ("\"a\"@en", OtherLiteral),
        (
            "\"1\"^^<http://www.w3.org/2001/XMLSchema#double>",
            OtherLiteral,
        ),
    ]
};

fn compared(constant: &str) -> String {
    format!("SELECT ?s WHERE {{?s <urn:p> ?x FILTER(?x >= {constant})}}")
}

/// Changing only a compared constant's datatype family changes the plan hash; a constant
/// of the same family keeps the hash and the program. The generation mode is in the hash.
#[test]
fn constant_classes_and_generation_modes_change_the_plan_hash() {
    use sparq_zk_query::plan::{ConstantClass, GenerationMode, Parameter};
    let plan = |c: &str| lower(&compared(c), B).unwrap();
    for (a, class_a) in CONSTANTS {
        let plan_a = plan(a);
        let Some(Parameter::Term(constant)) = plan_a.parameters().last() else {
            panic!("{a}: the compared constant is the last parameter");
        };
        assert_eq!(ConstantClass::of(constant), *class_a, "{a}");
        for (b, class_b) in CONSTANTS {
            let same_hash = plan_a.hash() == plan(b).hash();
            assert_eq!(same_hash, class_a == class_b, "{a} and {b}");
            if class_a == class_b {
                assert_eq!(generate(&plan_a).unwrap(), generate(&plan(b)).unwrap());
            }
        }
    }
    // Public list members are data: their class never reaches the mask or the program.
    let list = |c: &str| {
        lower(
            &format!("SELECT ?s WHERE {{?s <urn:p> ?x FILTER(?x IN ({c}, {c}))}}"),
            B,
        )
        .unwrap()
    };
    let reference = list(CONSTANTS[0].0);
    for (c, _) in CONSTANTS {
        assert_eq!(list(c).hash(), reference.hash(), "{c}");
        assert_eq!(generate(&list(c)).unwrap(), generate(&reference).unwrap());
    }
    let p = plan("18");
    let modes = [
        GenerationMode::Operator,
        GenerationMode::Suite,
        GenerationMode::CanonicalEnvelope,
    ]
    .map(|m| p.hash_for(m));
    assert_eq!(
        modes
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        3
    );
    assert_eq!(p.hash(), modes[2]);
}

#[test]
fn fixed_operand_package_is_identical_with_ordered_json() {
    use sha2::{Digest, Sha256};
    let plan = lower(r#"SELECT (CONCAT(?x, "é"@fr) AS ?v) { ?s <urn:p> ?x }"#, B).unwrap();
    let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
    let digest = Sha256::digest(serde_json::to_vec(&package.files).unwrap());
    assert_eq!(
        format!("{digest:x}"),
        "434dc6deb250c327dc534947ad8788149f24ef394e2c40f44abda49aa3d3225a"
    );
}
