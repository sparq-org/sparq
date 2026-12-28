#[path = "support/authenticated.rs"]
mod authenticated;
#[path = "support/fixture.rs"]
mod fixture_support;
#[path = "../../sparq-zk-compose/tests/support/mod.rs"]
mod support;

use fixture_support::{fixture, FixtureEncoder};
use sparq_zk_compose::driver::ProgramProver;
use sparq_zk_query::{
    capacity::Bounds,
    codegen::generate_operator_fixture as generate,
    interp::{evaluate, ResultValue, Trace},
    lower::lower,
    witness::prover_toml,
};

use fixture_support::Workspace;

#[test]
fn repeated_scan_variable_keeps_the_first_position_payload() {
    let Some(gate) = support::gate(
        "repeated_scan_variable_keeps_the_first_position_payload",
        &["nargo", "bb"],
    ) else {
        return;
    };
    check_repeated_scan("ASK { ?x <urn:p> ?x }", "scan first payload");
    check_repeated_scan("ASK { ?x !<urn:q> ?x }", "operator rows");
    support::complete(gate);
}

fn check_repeated_scan(query: &str, diagnostic: &str) {
    let rdf = "<urn:a> <urn:p> <urn:b> .\n<urn:a> <urn:p> <urn:a> .\n";
    let (mut data, _) = fixture_support::dataset(rdf);
    let matching = &mut data[0].quads[1];
    matching[0].key[31] = 11;
    matching[2].key[31] = 22;
    let [subject, _, object, _] = *matching;
    assert!(subject.same_term(object));
    assert_ne!(subject, object);

    let plan = lower(
        query,
        Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 4,
        },
    )
    .unwrap();
    let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
    fixture_support::assert_engine(query, rdf, &trace.result);
    let mut changed = trace.clone();
    // Keep the projection consistent so only the scan can reject the later payload.
    for table in &mut changed.tables {
        assert_eq!(table.rows, vec![vec![subject]], "{query}");
        table.rows[0][0] = object;
    }

    let package = generate(&plan).unwrap();
    let workspace = Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    let render = |trace: &Trace, digest| {
        prover_toml(&plan, &data, &FixtureEncoder, trace, digest, [3; 32]).unwrap()
    };
    let input = render(&trace, [7; 32]);
    driver.execute(&input, "first_position").unwrap();
    fixture_support::assert_execution_refused(
        &driver,
        &render(&changed, [7; 32]),
        "later_position",
        diagnostic,
    );
    fixture_support::assert_result_refused(&driver, &trace, |changed| render(changed, [7; 32]));
    fixture_support::assert_digest_refused(&driver, &input, &render(&trace, [8; 32]));
}

#[test]
fn indexed_scan_hints_execute_in_each_witness_layout() {
    let Some(gate) = support::gate(
        "indexed_scan_hints_execute_in_each_witness_layout",
        &["nargo", "bb"],
    ) else {
        return;
    };
    use sparq_zk_query::{
        codegen::{generate as canonical, generate_suite_fixture},
        credential::{assemble_issuer_dataset, SuiteEncoder},
        interp::evaluate_dataset,
        witness::{
            prover_toml_enveloped, prover_toml_suite_fixture, EnvelopeInput, EnvelopeWitness,
        },
    };
    let bounds = Bounds {
        credentials: 2,
        quads_per_credential: 8,
        rows_per_table: 4,
    };
    let plan = lower("ASK {?s <urn:p> ?o}", bounds)
        .unwrap()
        .with_credential_quad_bounds(&[4, 8])
        .unwrap();
    let credentials = vec![
        authenticated::sign("<urn:a> <urn:q> <urn:b> .\n", 0),
        authenticated::fixture().remove(0),
    ];
    let cells = credentials
        .iter()
        .enumerate()
        .map(|(i, c)| c.cells(i as u32).unwrap())
        .collect::<Vec<_>>();
    let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
    let operator = prover_toml(&plan, &cells, &SuiteEncoder, &trace, [7; 32], [3; 32]).unwrap();
    let suite = prover_toml_suite_fixture(
        &plan,
        &credentials,
        &trace,
        [7; 32],
        [3; 32],
        authenticated::issuer_root(),
    )
    .unwrap();
    let wildcard_plan = lower("SELECT * WHERE {?s ?p ?o}", bounds)
        .unwrap()
        .with_credential_quad_bounds(&[4, 8])
        .unwrap();
    let policy = authenticated::canonical_policy();
    let canonical_data = [
        authenticated::canonical_sign("", 0),
        authenticated::canonical_sign("<urn:a> <urn:p> <urn:o> .", 1),
    ];
    let dataset = assemble_issuer_dataset(&canonical_data, &policy.trust_members, [7; 32]).unwrap();
    let wildcard_trace = evaluate_dataset(&wildcard_plan, &dataset, &SuiteEncoder).unwrap();
    assert_eq!(wildcard_trace.tables[0].rows.len(), 4);
    let envelope = prover_toml_enveloped(
        &wildcard_plan,
        &canonical_data,
        &wildcard_trace,
        [7; 32],
        [3; 32],
        EnvelopeInput {
            policy: &policy,
            evidence: &EnvelopeWitness::default(),
            revealed: None,
        },
    )
    .unwrap();
    for (package, input) in [
        (generate(&plan).unwrap(), operator),
        (generate_suite_fixture(&plan).unwrap(), suite),
        (canonical(&wildcard_plan).unwrap(), envelope),
    ] {
        let workspace = Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        driver.execute(&input, "scan_honest").unwrap();
        for name in ["target_0", "source_0"] {
            let line = input
                .lines()
                .find(|line| line.starts_with(&format!("{name} = [")))
                .unwrap();
            let count = line.split(',').count();
            let bad = format!("{name} = [{}]", vec!["4294967295"; count].join(", "));
            assert!(
                driver
                    .execute(&input.replace(line, &bad), "scan_wrong_hint")
                    .is_err(),
                "{name}"
            );
        }
    }
    support::complete(gate);
}

#[test]
fn generated_driver_refuses_path_packages_before_io() {
    for name in [
        "",
        ".",
        "..",
        "../query",
        "a/b",
        "--query",
        "1query",
        "query.name",
        "query-name",
        "q%00",
    ] {
        match ProgramProver::new("/unused", name) {
            Err(sparq_zk_compose::driver::DriverError::Io(e)) => {
                assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput)
            }
            _ => panic!("package must be refused before tooling: {name:?}"),
        }
    }
    assert!(ProgramProver::new("/unused", "query_abc").is_ok());
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn generated_program_executes_trace_and_refuses_changed_rows_and_results() {
    let Some(gate) = support::gate(
        "generated_program_executes_trace_and_refuses_changed_rows_and_results",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let plan = lower(
        "SELECT ?s WHERE {?s <urn:p> ?x FILTER(?x >= 1 && ?x < 3)}",
        Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 4,
        },
    )
    .unwrap();
    let data = fixture();
    let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
    let package = generate(&plan).unwrap();
    let workspace = Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    let artifact = driver.compile().unwrap();
    sparq_zk_query::statement::Layout::new(&plan)
        .audit_artifact(&serde_json::from_slice(&std::fs::read(artifact).unwrap()).unwrap())
        .unwrap();
    let input = prover_toml(&plan, &data, &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
    driver.execute(&input, "honest").unwrap();
    for name in [
        "request_digest",
        "input_commitment",
        "signature_mode",
        "bounds",
        "parameters",
        "indices",
        "result",
        "statement_binding",
        "presentation_salt",
    ] {
        let altered = input
            .lines()
            .map(|line| {
                if line.starts_with(&format!("{name} = ")) {
                    let position = line
                        .find("0x")
                        .map(|i| i + 65)
                        .unwrap_or_else(|| line.find(|c: char| c.is_ascii_digit()).unwrap());
                    let mut bytes = line.as_bytes().to_vec();
                    bytes[position] = if bytes[position] == b'1' { b'2' } else { b'1' };
                    String::from_utf8(bytes).unwrap()
                } else {
                    line.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert_ne!(input.trim_end(), altered);
        assert!(
            driver.execute(&altered, "changed_public").is_err(),
            "{name}"
        );
    }
    for (i, t) in trace.tables.iter().enumerate() {
        for (r, row) in t.rows.iter().enumerate() {
            for v in 0..row.len() {
                let mut altered = trace.clone();
                altered.tables[i].rows[r][v].enc[31] ^= 1;
                let input =
                    prover_toml(&plan, &data, &FixtureEncoder, &altered, [7; 32], [3; 32]).unwrap();
                assert!(
                    driver.execute(&input, "changed_table").is_err(),
                    "table {i}, row {r}, column {v}"
                );
            }
        }
    }
    let mut altered = trace.clone();
    if let ResultValue::Select { rows, .. } = &mut altered.result {
        rows[0][0].enc[31] ^= 1;
    } else {
        panic!("SELECT")
    }
    let input = prover_toml(&plan, &data, &FixtureEncoder, &altered, [7; 32], [3; 32]).unwrap();
    assert!(driver.execute(&input, "changed_result").is_err());
    larger_table_scan_projection_and_distinct_execute_with_controls();
    support::complete(gate);
}

fn larger_table_scan_projection_and_distinct_execute_with_controls() {
    let query = "SELECT DISTINCT ?p WHERE {?s ?p ?o}";
    let rdf = (0..32)
        .map(|i| format!("<urn:s{i}> <urn:p{}> <urn:o{i}> .\n", i % 4))
        .collect::<String>();
    let (data, _) = fixture_support::dataset(&rdf);
    let plan = lower(
        query,
        Bounds {
            credentials: 1,
            quads_per_credential: 64,
            rows_per_table: 32,
        },
    )
    .unwrap();
    let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
    fixture_support::assert_engine(query, &rdf, &trace.result);
    let package = generate(&plan).unwrap();
    let workspace = Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    let artifact = driver.compile().unwrap();
    sparq_zk_query::statement::Layout::new(&plan)
        .audit_artifact(&serde_json::from_slice(&std::fs::read(artifact).unwrap()).unwrap())
        .unwrap();
    let input = prover_toml(&plan, &data, &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
    driver.execute(&input, "larger_table_honest").unwrap();
    for table in 0..trace.tables.len() {
        let mut changed = trace.clone();
        changed.tables[table].rows[0][0].enc[31] ^= 1;
        let input = prover_toml(&plan, &data, &FixtureEncoder, &changed, [7; 32], [3; 32]).unwrap();
        assert!(
            driver.execute(&input, "larger_table_changed_row").is_err(),
            "table {table}"
        );
    }
    let mut changed = trace.clone();
    changed.tables[0].rows.swap(0, 31);
    let input = prover_toml(&plan, &data, &FixtureEncoder, &changed, [7; 32], [3; 32]).unwrap();
    assert!(driver.execute(&input, "larger_table_reordered").is_err());
    let (overflow, _) =
        fixture_support::dataset(&(rdf + "<urn:overflow> <urn:p0> <urn:oextra> .\n"));
    let input = prover_toml(&plan, &overflow, &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
    assert!(driver.execute(&input, "larger_table_overflow").is_err());
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn generated_n0_shapes_execute_with_exact_table_controls() {
    use fixture_support::{iri, quad};
    use sparq_zk_query::interp::CredentialCells;
    let Some(gate) = support::gate(
        "generated_n0_shapes_execute_with_exact_table_controls",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let mut paired = fixture();
    paired.push(CredentialCells {
        quads: vec![
            quad(&iri("urn:a"), &iri("urn:q"), &iri("urn:g")),
            quad(&iri("urn:b"), &iri("urn:q"), &iri("urn:h")),
        ],
    });
    let decimal = |s: &str| {
        oxrdf::Literal::new_typed_literal(
            s,
            oxrdf::NamedNode::new("http://www.w3.org/2001/XMLSchema#decimal").unwrap(),
        )
        .into()
    };
    let decimals = vec![CredentialCells {
        quads: vec![
            quad(&iri("urn:a"), &iri("urn:p"), &decimal("1.25")),
            quad(&iri("urn:b"), &iri("urn:p"), &decimal("2.5")),
        ],
    }];
    let cases = vec![
        ("SELECT ?s WHERE {?s <urn:p> ?x}", fixture()),
        ("SELECT ?s WHERE {?s <urn:p> ?x . ?s <urn:p> ?y}", fixture()),
        ("SELECT ?s WHERE {?s <urn:p> ?x . ?s <urn:q> ?y}", paired),
        (
            "SELECT ?s WHERE {?s <urn:p> ?x FILTER(?x >= 1 && ?x < 2)}",
            fixture(),
        ),
        (
            "SELECT ?s WHERE {?s <urn:p> ?x FILTER(?x >= 1.25 && ?x < 2.5)}",
            decimals,
        ),
        (
            "SELECT ?s WHERE {?s <urn:p> ?x FILTER(?x IN (1,?missing,2))}",
            fixture(),
        ),
        (
            "SELECT ?x WHERE {VALUES ?x {1 1 UNDEF} VALUES ?y {1}}",
            vec![],
        ),
        ("SELECT ?p WHERE {?s ?p ?o}", fixture()),
        ("SELECT DISTINCT ?p WHERE {?s ?p ?o}", fixture()),
        (
            "SELECT ?s WHERE {?s <urn:p> ?x} LIMIT 1 OFFSET 1",
            fixture(),
        ),
        ("SELECT ?s WHERE {?s <urn:p> ?x} LIMIT 0", fixture()),
        ("SELECT * WHERE {}", fixture()),
        ("ASK {}", vec![]),
        ("ASK {?s <urn:p> ?x}", fixture()),
        ("ASK {?s <urn:p> ?x FILTER(?x > 8)}", fixture()),
        ("ASK {FILTER(!( ?missing && false))}", vec![]),
        ("ASK {FILTER(2 NOT IN (1,3))}", vec![]),
        ("ASK {VALUES ?x {1} FILTER(?x IN ())}", vec![]),
    ];
    for (query, data) in cases {
        let plan = lower(
            query,
            Bounds {
                credentials: 2,
                quads_per_credential: 4,
                rows_per_table: 4,
            },
        )
        .unwrap();
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        let package = generate(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let input = prover_toml(&plan, &data, &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
        driver
            .execute(&input, "honest")
            .unwrap_or_else(|e| panic!("{query}: {e}"));
        for (i, table) in trace.tables.iter().enumerate() {
            let mut wrong = trace.clone();
            if let Some(row) = wrong.tables[i].rows.first_mut() {
                if let Some(cell) = row.first_mut() {
                    cell.enc[31] ^= 1;
                } else {
                    wrong.tables[i].rows.pop();
                }
            } else {
                wrong.tables[i].rows.push(vec![
                    sparq_zk_query::interp::Cell::default();
                    plan.nodes()[i].output.variables.len()
                ]);
            }
            let input =
                prover_toml(&plan, &data, &FixtureEncoder, &wrong, [7; 32], [3; 32]).unwrap();
            assert!(
                driver.execute(&input, "changed_table").is_err(),
                "{query}, table {i}, original rows {}",
                table.rows.len()
            );
        }
        let result_line = input.lines().find(|l| l.starts_with("result = ")).unwrap();
        let changed = match trace.result {
            ResultValue::Ask(value) => input.replace(
                result_line,
                if value {
                    "result = false"
                } else {
                    "result = true"
                },
            ),
            ResultValue::Select { .. } | ResultValue::Construct(_) => {
                let mut line = result_line.as_bytes().to_vec();
                let position = result_line.find("enc = \"0x").unwrap() + "enc = \"0x".len() + 63;
                line[position] = if line[position] == b'1' { b'2' } else { b'1' };
                input.replace(result_line, &String::from_utf8(line).unwrap())
            }
        };
        assert!(
            driver.execute(&changed, "changed_result").is_err(),
            "{query}, result"
        );
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn seeded_engine_interpreter_and_circuit_differential() {
    let Some(gate) = support::gate(
        "seeded_engine_interpreter_and_circuit_differential",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let seeds = std::env::var("SPARQ_NOIR_QUERY_SEED")
        .map(|s| vec![s.parse().expect("integer seed")])
        .unwrap_or_else(|_| vec![0, 1, 7, 41, 893, 1201]);
    let mut workspaces = std::collections::BTreeMap::new();
    for seed in seeds {
        let (rdf, _, _) = fixture_support::generated_dataset(seed);
        let credential = authenticated::sign(&rdf, seed);
        assert_eq!(
            credential.issuer_root().unwrap(),
            authenticated::issuer_root()
        );
        let data = vec![credential.cells(0).unwrap()];
        for query in fixture_support::DIFFERENTIAL_QUERIES {
            let plan = lower(
                query,
                Bounds {
                    credentials: 1,
                    quads_per_credential: 16,
                    rows_per_table: 8,
                },
            )
            .unwrap();
            let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
            fixture_support::assert_engine(query, &rdf, &trace.result);
            let package = sparq_zk_query::codegen::generate_operator_fixture(&plan).unwrap();
            let workspace = workspaces
                .entry(plan.hash())
                .or_insert_with(|| Workspace::new(&package));
            let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
            let input =
                prover_toml(&plan, &data, &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
            driver
                .execute(&input, "differential")
                .unwrap_or_else(|e| panic!("seed={seed}, {query}: {e}"));
            for (node, table) in trace.tables.iter().enumerate() {
                for row in 0..table.rows.len() {
                    let mut altered = trace.clone();
                    if let Some(cell) = altered.tables[node].rows[row].first_mut() {
                        cell.enc[31] ^= 1;
                    } else {
                        altered.tables[node].rows.remove(row);
                    }
                    let input =
                        prover_toml(&plan, &data, &FixtureEncoder, &altered, [7; 32], [3; 32])
                            .unwrap();
                    assert!(
                        driver.execute(&input, "altered_row").is_err(),
                        "seed={seed}, {query}, table={node}, row={row}"
                    );
                }
            }
            // A fixed binding also controls a changed request on every generated shape.
            let changed = input.replace("request_digest = [7,", "request_digest = [8,");
            assert_ne!(input, changed);
            assert!(
                driver.execute(&changed, "altered_request").is_err(),
                "seed={seed}, {query}"
            );
        }
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn constant_membership_length_is_data_and_inactive_values_cannot_match() {
    use sparq_zk_query::{
        codegen::generate_operator_fixture,
        interp::{CredentialCells, ResultValue},
    };
    let Some(gate) = support::gate(
        "constant_membership_length_is_data_and_inactive_values_cannot_match",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let b = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 2,
    };
    let a = lower("ASK {?s <urn:p> ?x FILTER(?x IN(7,0))}", b).unwrap();
    let short = lower("ASK {?s <urn:p> ?x FILTER(?x IN(7))}", b).unwrap();
    let package = generate_operator_fixture(&a).unwrap();
    assert_eq!(a.hash(), short.hash());
    assert_eq!(package, generate_operator_fixture(&short).unwrap());
    let data = vec![CredentialCells {
        quads: vec![fixture_support::quad(
            &fixture_support::iri("urn:s"),
            &fixture_support::iri("urn:p"),
            &fixture_support::integer(0),
        )],
    }];
    let yes = sparq_zk_query::interp::evaluate(&a, &data, &FixtureEncoder).unwrap();
    let no = sparq_zk_query::interp::evaluate(&short, &data, &FixtureEncoder).unwrap();
    assert_eq!(yes.result, ResultValue::Ask(true));
    assert_eq!(no.result, ResultValue::Ask(false));
    let workspace = Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    for (plan, trace, tag) in [
        (&a, &yes, "active_suffix"),
        (&short, &no, "inactive_suffix"),
    ] {
        let input = sparq_zk_query::witness::prover_toml(
            plan,
            &data,
            &FixtureEncoder,
            trace,
            [7; 32],
            [3; 32],
        )
        .unwrap();
        driver.execute(&input, tag).unwrap();
    }
    // The parameter cells are identical; only the stored list length changes.
    // Rebind the complete statement while retaining the incompatible old trace.
    let altered = sparq_zk_query::witness::prover_toml(
        &short,
        &data,
        &FixtureEncoder,
        &yes,
        [7; 32],
        [3; 32],
    )
    .unwrap();
    let error = driver.execute(&altered, "inactive_match").unwrap_err();
    assert!(error.to_string().contains("operator length"), "{error}");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn mixed_string_classes_execute_and_refuse_rebound_wrong_traces() {
    let Some(gate) = support::gate(
        "mixed_string_classes_execute_and_refuse_rebound_wrong_traces",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 2,
    };
    let cases = fixture_support::mixed_string_queries();
    let traces = cases
        .iter()
        .map(|(query, expected, engine)| {
            let plan = lower(query, bounds).unwrap();
            let trace = evaluate(&plan, &[], &FixtureEncoder).unwrap();
            assert_eq!(trace.result, ResultValue::Ask(*expected), "{query}");
            fixture_support::assert_engine(query, "", &ResultValue::Ask(*engine));
            (plan, trace)
        })
        .collect::<Vec<_>>();
    // Constant datatype classes are part of the program identity, so cases share a
    // program only when their constants have the same classes in the same order.
    let mut programs: Vec<(_, Workspace, ProgramProver)> = vec![];
    let mut rebound = 0;
    for (i, (plan, trace)) in traces.iter().enumerate() {
        let package = generate(plan).unwrap();
        if !programs.iter().any(|(p, _, _)| *p == package) {
            let workspace = Workspace::new(&package);
            let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
            programs.push((package.clone(), workspace, driver));
        }
        let driver = &programs.iter().find(|(p, _, _)| *p == package).unwrap().2;
        let input = prover_toml(plan, &[], &FixtureEncoder, trace, [7; 32], [3; 32]).unwrap();
        driver.execute(&input, &format!("honest_{i}")).unwrap();
        let Some((_, wrong)) = traces.iter().find(|(other_plan, other)| {
            other.result != trace.result && generate(other_plan).unwrap() == package
        }) else {
            continue;
        };
        let input = prover_toml(plan, &[], &FixtureEncoder, wrong, [7; 32], [3; 32]).unwrap();
        let error = driver.execute(&input, &format!("wrong_{i}")).unwrap_err();
        assert!(error.to_string().contains("operator length"), "{error}");
        rebound += 1;
    }
    assert!(rebound > 0, "no program had traces with both results");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn public_large_predicates_bind_active_and_empty_results() {
    let Some(gate) = support::gate(
        "public_large_predicates_bind_active_and_empty_results",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 2,
    };
    let query = "ASK {?s <urn:p> ?x FILTER((1000000000000000000 > 0) || false)}";
    let large = lower(query, bounds).unwrap();
    let opposite = lower(&query.replace("> 0", "< 0"), bounds).unwrap();
    assert_ne!(large.hash(), opposite.hash());
    let package = generate(&large).unwrap();
    let empty = evaluate(&large, &[], &FixtureEncoder).unwrap();
    assert_eq!(empty.result, ResultValue::Ask(false));
    fixture_support::assert_engine(query, "", &empty.result);
    let workspace = Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    driver
        .execute(
            &prover_toml(&large, &[], &FixtureEncoder, &empty, [7; 32], [3; 32]).unwrap(),
            "inactive_values",
        )
        .unwrap();
    let rdf = "<urn:s> <urn:p> <urn:o> .";
    let data = fixture_support::dataset(rdf).0;
    let active = evaluate(&large, &data, &FixtureEncoder).unwrap();
    assert_eq!(active.result, ResultValue::Ask(true));
    fixture_support::assert_engine(query, rdf, &active.result);
    let render =
        |t: &Trace| prover_toml(&large, &data, &FixtureEncoder, t, [7; 32], [3; 32]).unwrap();
    driver.execute(&render(&active), "active_values").unwrap();
    let rejected = evaluate(&opposite, &data, &FixtureEncoder).unwrap();
    assert_eq!(rejected.result, ResultValue::Ask(false));
    fixture_support::assert_execution_refused(
        &driver,
        &render(&rejected),
        "wrong_predicate",
        "operator length",
    );
    fixture_support::assert_result_refused(&driver, &active, render);
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn folded_arithmetic_executes_with_bound_tables_results_and_digest() {
    let Some(gate) = support::gate(
        "folded_arithmetic_executes_with_bound_tables_results_and_digest",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 2,
    };
    for expr in ["1 + 2 = 3", "?x + 0 < 1 + 1"] {
        let query = format!("SELECT ?x WHERE {{ VALUES ?x {{ 1 2 }} FILTER({expr}) }}");
        let plan = lower(&query, bounds).unwrap();
        let trace = evaluate(&plan, &[], &FixtureEncoder).unwrap();
        fixture_support::assert_engine(&query, "", &trace.result);
        let package = generate(&plan).unwrap();
        let source = &package.files[&format!("{}/src/main.nr", package.name)];
        assert_eq!(
            source.matches("ops_closed_arith::Step {op:2,").count(),
            usize::from(expr.contains("?x"))
        );
        let workspace = Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let render = |t: &sparq_zk_query::interp::Trace, digest| {
            prover_toml(&plan, &[], &FixtureEncoder, t, digest, [3; 32]).unwrap()
        };
        let input = render(&trace, [7; 32]);
        driver.execute(&input, "folded").unwrap();
        let mut changed = trace.clone();
        changed.tables[1].rows.pop().unwrap();
        fixture_support::assert_execution_refused(
            &driver,
            &render(&changed, [7; 32]),
            "altered_filter",
            "operator length",
        );
        fixture_support::assert_result_refused(&driver, &trace, |t| render(t, [7; 32]));
        fixture_support::assert_digest_refused(&driver, &input, &render(&trace, [8; 32]));
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn term_test_on_four_full_credentials_releases_sixty_four_rows() {
    use sparq_zk_query::capacity::OpeningProfile;
    use std::fmt::Write;

    let Some(gate) = support::gate(
        "term_test_on_four_full_credentials_releases_sixty_four_rows",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let bounds = Bounds {
        credentials: 4,
        quads_per_credential: 256,
        rows_per_table: 64,
    };
    let query = "SELECT (isIRI(?x) AS ?iri) { <urn:subject> <urn:p> ?x }";
    let plan = lower(query, bounds)
        .unwrap()
        .with_opening_profile(OpeningProfile::Wide);
    let mut data = vec![];
    let mut rdf = String::new();
    for c in 0..bounds.credentials {
        let mut doc = String::new();
        // Only the final sixteen triples of each input match. The last
        // credential supplies both 256-byte IRIs and 128-byte literals.
        for n in 0..bounds.quads_per_credential {
            let suffix = format!("{c}{n:03}");
            if n < 240 {
                writeln!(doc, "<urn:subject> <urn:other> <urn:noise{suffix}> .").unwrap();
            } else if n % 2 == 0 {
                let iri = format!("urn:{}{suffix}", "r".repeat(248));
                assert_eq!(iri.len(), 256);
                writeln!(doc, "<urn:subject> <urn:p> <{iri}> .").unwrap();
            } else {
                let literal = format!("{}{suffix}", "λ".repeat(62));
                assert_eq!(literal.len(), 128);
                writeln!(doc, "<urn:subject> <urn:p> \"{literal}\" .").unwrap();
            }
        }
        // Rust checks the signatures. The operator circuit consumes the
        // resulting cells and checks the dataset commitment and query.
        let credential = authenticated::sign(&doc, c.into());
        assert_eq!(
            credential.issuer_root().unwrap(),
            authenticated::issuer_root()
        );
        let cells = credential
            .cells_with_profile(c, OpeningProfile::Wide)
            .unwrap();
        assert_eq!(cells.quads.len(), 256);
        data.push(cells);
        rdf.push_str(&doc);
    }
    let mut trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
    fixture_support::assert_engine(query, &rdf, &trace.result);
    let ResultValue::Select { rows, .. } = &trace.result else {
        panic!("expected SELECT")
    };
    assert_eq!(rows.len(), 64);
    assert_eq!(
        rows.iter()
            .filter(|row| row[0].same_term(rows[0][0]))
            .count(),
        32
    );
    let answer = trace.release(&plan, &[], &FixtureEncoder).unwrap();
    assert_eq!(
        answer.encode_for_plan(&plan).unwrap(),
        trace.witness_result(&plan).unwrap()
    );

    let package = generate(&plan).unwrap();
    let workspace = Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    let render =
        |t: &Trace, digest| prover_toml(&plan, &data, &FixtureEncoder, t, digest, [3; 32]).unwrap();
    let input = render(&trace, [7; 32]);
    driver.execute(&input, "full_term_test").unwrap();
    fixture_support::assert_result_refused(&driver, &trace, |t| render(t, [7; 32]));
    fixture_support::assert_digest_refused(&driver, &input, &render(&trace, [8; 32]));
    support::complete(gate);
}
