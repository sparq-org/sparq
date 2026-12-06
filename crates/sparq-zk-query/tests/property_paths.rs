#[allow(dead_code)]
#[path = "support/authenticated.rs"]
mod authenticated;
#[path = "support/fixture.rs"]
mod fixtures;
#[path = "../../sparq-zk-compose/tests/support/mod.rs"]
mod support;

use fixtures::{assert_engine, dataset, iri, FixtureEncoder, Workspace};
use sparq_zk_compose::driver::ProgramProver;
use sparq_zk_query::{
    capacity::Bounds,
    codegen::{generate_enveloped, generate_operator_fixture},
    credential::{assemble_issuer_dataset, SuiteEncoder, VERIFIED_ISSUER, VERIFIED_ISSUERS},
    credential_graphs::evaluate_cells_for_request,
    interp::{evaluate, evaluate_dataset, CredentialCells, EncodeTerm, ResultValue, Trace},
    lower::lower,
    plan::{Operator, Plan},
    plan_closed::ClosedOperator,
    witness::{prover_toml, prover_toml_enveloped, EnvelopeInput, EnvelopeWitness},
    Error,
};

const B: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 4,
    rows_per_table: 4,
};
const DIAMOND: &str = "<urn:a> <urn:p> <urn:b> .\n\
                       <urn:a> <urn:p> <urn:c> .\n\
                       <urn:b> <urn:q> <urn:d> .\n\
                       <urn:c> <urn:q> <urn:d> .\n";
const CYCLE: &str = "<urn:a> <urn:p> <urn:b> .\n<urn:b> <urn:p> <urn:a> .\n";
const LITERAL: &str = "<urn:a> <urn:p> \"2\" .\n<urn:a> <urn:q> <urn:c> .\n";
const CASES: &[(&str, &str, usize)] = &[
    ("SELECT * { ?s <urn:p>/<urn:q> ?o }", DIAMOND, 2),
    (
        "SELECT ?o { <urn:d> (^(<urn:p>/<urn:q>)|^(<urn:p>/<urn:q>)) ?o }",
        DIAMOND,
        4,
    ),
    ("SELECT ?o { <urn:a> (<urn:p>|<urn:p>)+ ?o }", CYCLE, 2),
    ("SELECT ?s { ?s <urn:p>+ ?s }", CYCLE, 2),
    ("SELECT ?o { <urn:missing> <urn:p>* ?o }", "", 1),
    ("SELECT ?s { ?s <urn:p>? <urn:missing> }", CYCLE, 1),
    ("SELECT ?s ?o { ?s <urn:p>? ?o }", LITERAL, 4),
    ("SELECT ?o { <urn:a> !<urn:p> ?o }", LITERAL, 1),
    ("SELECT ?s { ?s !<urn:p> \"2\" }", LITERAL, 0),
];

fn fixture(query: &str, rdf: &str, count: usize) -> (Plan, Vec<CredentialCells>, Trace) {
    let plan = lower(query, B).unwrap();
    let (data, _) = dataset(rdf);
    let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
    assert_engine(query, rdf, &trace.result);
    let ResultValue::Select { variables, rows } = &trace.result else {
        panic!("expected SELECT");
    };
    assert_eq!(rows.len(), count, "{query}");
    if query.starts_with("SELECT *") {
        assert_eq!(variables, &["o", "s"]);
    }
    (plan, data, trace)
}

#[test]
fn property_path_endpoint_bags_and_sets_match_engine() {
    for &(query, rdf, count) in CASES {
        fixture(query, rdf, count);
    }
    for (query, expected) in [
        ("ASK { <urn:a> <urn:p>+ <urn:b> }", true),
        ("ASK { <urn:missing> <urn:p>* <urn:other> }", false),
        ("ASK { <urn:missing> <urn:p>? <urn:missing> }", true),
        ("ASK { VALUES ?s { <urn:missing> } ?s <urn:p>* ?o }", false),
    ] {
        let plan = lower(query, B).unwrap();
        let (data, _) = dataset(CYCLE);
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        assert_engine(query, CYCLE, &trace.result);
        assert_eq!(trace.result, ResultValue::Ask(expected));
    }
}

#[test]
fn reachability_refuses_oversized_closure_even_if_result_fits() {
    let rdf = "<urn:a> <urn:p> <urn:b> .\n<urn:b> <urn:p> <urn:c> .\n<urn:c> <urn:p> <urn:d> .\n";
    let (data, _) = dataset(rdf);
    for (bounds, query) in [
        (B, "SELECT ?s { ?s <urn:p>+ ?s }"),
        (
            Bounds {
                rows_per_table: 3,
                ..B
            },
            "ASK { <urn:a> <urn:p>* <urn:b> }",
        ),
    ] {
        let plan = lower(query, bounds).unwrap();
        assert_eq!(
            evaluate(&plan, &data, &FixtureEncoder).unwrap_err(),
            Error::Capacity("property path reachability table".into()),
        );
    }
}

#[test]
fn property_path_wiring_is_committed_by_the_plan_hash() {
    for (original, renamed) in [
        (
            "SELECT ?o { <urn:a> <urn:p>/<urn:q> ?o }",
            "SELECT ?x { <urn:b> <urn:u>/<urn:v> ?x }",
        ),
        (
            "SELECT ?o { <urn:a> (<urn:p>/<urn:q>|^<urn:r>) ?o }",
            "SELECT ?x { <urn:b> (<urn:u>/<urn:v>|^<urn:w>) ?x }",
        ),
    ] {
        let base = lower(original, B).unwrap();
        let renamed = lower(renamed, B).unwrap();
        assert_eq!(base.hash(), renamed.hash());
        assert_eq!(
            generate_operator_fixture(&base).unwrap().files,
            generate_operator_fixture(&renamed).unwrap().files,
        );
    }
    let star = lower("SELECT ?o { <urn:a> <urn:p>* ?o }", B)
        .unwrap()
        .hash();
    for query in [
        "SELECT ?o { <urn:a> <urn:p>+ ?o }",
        "SELECT ?o { <urn:a> <urn:p>? ?o }",
        "SELECT ?o { ?o <urn:p>* <urn:a> }",
        "SELECT ?o { GRAPH ?g { <urn:a> <urn:p>* ?o } }",
    ] {
        assert_ne!(star, lower(query, B).unwrap().hash(), "{query}");
    }
    assert_ne!(
        star,
        lower(
            "SELECT ?o { <urn:a> <urn:p>* ?o }",
            Bounds {
                rows_per_table: 8,
                ..B
            }
        )
        .unwrap()
        .hash(),
    );
    assert_eq!(
        lower("ASK { _:ordinary <urn:p>/<urn:q> ?o }", B).unwrap_err(),
        Error::Unsupported("query blank node".into()),
    );
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn generated_paths_execute_with_bag_set_and_graph_scope_controls() {
    let Some(gate) = support::gate(
        "generated_paths_execute_with_bag_set_and_graph_scope_controls",
        &["nargo", "bb"],
    ) else {
        return;
    };
    // The corpus covers the plain forms. These exercise nested wiring and seed selection.
    for &(query, rdf, count) in &CASES[1..8] {
        let (plan, data, trace) = fixture(query, rdf, count);
        execute(&plan, &data, trace);
    }

    let query = "SELECT ?o { GRAPH ?g { <urn:a> <urn:p>* ?o } }";
    let mut data = dataset("<urn:a> <urn:p> <urn:b> .\n").0;
    data.extend(dataset("<urn:b> <urn:p> <urn:c> .\n").0);
    let plan = lower(
        query,
        Bounds {
            credentials: 2,
            ..B
        },
    )
    .unwrap();
    let trace = evaluate_cells_for_request(&plan, &data, &FixtureEncoder, [7; 32]).unwrap();
    let ResultValue::Select { rows, .. } = &trace.result else {
        panic!("expected SELECT");
    };
    let mut got = rows.iter().map(|r| r[0].enc).collect::<Vec<_>>();
    let mut expected =
        ["urn:a", "urn:a", "urn:b"].map(|s| FixtureEncoder.encode(&iri(s)).unwrap().enc);
    got.sort_unstable();
    expected.sort_unstable();
    assert_eq!(got, expected);
    execute(&plan, &data, trace);
    support::complete(gate);
}

fn execute(plan: &Plan, data: &[CredentialCells], mut trace: Trace) {
    let package = generate_operator_fixture(plan).unwrap();
    let ws = Workspace::new(&package);
    let prover = ProgramProver::new(&ws.0, &package.name).unwrap();
    let render =
        |trace: &Trace| prover_toml(plan, data, &FixtureEncoder, trace, [7; 32], [3; 32]).unwrap();
    let input = render(&trace);
    prover.execute(&input, "path").unwrap();
    assert!(trace.tables[plan.result_node() as usize]
        .rows
        .pop()
        .is_some());
    assert!(prover
        .execute(&render(&trace), "missing_table_row")
        .is_err());
    let result = input
        .lines()
        .find(|line| line.starts_with("result = "))
        .unwrap();
    let mut changed = result.as_bytes().to_vec();
    let digit = result.find("enc = \"0x").unwrap() + "enc = \"0x".len() + 63;
    changed[digit] = if changed[digit] == b'1' { b'2' } else { b'1' };
    let changed = input.replace(result, &String::from_utf8(changed).unwrap());
    assert!(prover.execute(&changed, "changed_result").is_err());
    let changed = input.replace("request_digest = [7,", "request_digest = [8,");
    assert_ne!(input, changed);
    assert!(prover.execute(&changed, "changed_digest").is_err());
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn authenticated_path_endpoints_feed_the_checked_value_read() {
    let Some(gate) = support::gate(
        "authenticated_path_endpoints_feed_the_checked_value_read",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let rdf = "<urn:a> <urn:p> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> .";
    let query = "ASK { <urn:a> <urn:p>+ ?o FILTER(?o + 1 = 3 || ?o = true) }";
    let policy = authenticated::canonical_policy();
    let credentials = [authenticated::canonical_sign(rdf, 0)];
    let digest = [7; 32];
    let data = assemble_issuer_dataset(&credentials, &policy.trust_members, digest).unwrap();
    let plan = lower(query, B).unwrap();
    let mut trace = evaluate_dataset(&plan, &data, &SuiteEncoder).unwrap();
    assert_engine(query, rdf, &trace.result);
    assert_eq!(trace.result, ResultValue::Ask(true));
    let evidence = EnvelopeWitness::default();
    let render = |trace: &Trace| {
        prover_toml_enveloped(
            &plan,
            &credentials,
            trace,
            digest,
            [3; 32],
            EnvelopeInput {
                policy: &policy,
                evidence: &evidence,
                revealed: None,
            },
        )
        .unwrap()
    };
    let package = generate_enveloped(&plan).unwrap();
    let ws = Workspace::new(&package);
    let prover = ProgramProver::new(&ws.0, &package.name).unwrap();
    let input = render(&trace);
    prover.execute(&input, "authenticated_path").unwrap();
    let read = input
        .lines()
        .find(|line| line.starts_with("closed_reads_"))
        .expect("arithmetic endpoint has a lexical read");
    let changed_read = read.replacen("lexical=[50,", "lexical=[51,", 1);
    assert_ne!(read, changed_read);
    let error = prover
        .execute(&input.replace(read, &changed_read), "changed_path_read")
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("key disagrees with lexical form"),
        "{error}"
    );
    let reach = plan
        .nodes()
        .iter()
        .position(|node| {
            matches!(
                node.operator,
                Operator::Closed(ClosedOperator::PathReach { .. })
            )
        })
        .unwrap();
    trace.tables[reach].rows[0][1].key[31] ^= 1;
    assert!(prover
        .execute(&render(&trace), "changed_path_payload")
        .is_err());
    let changed = input.replace("result = true\n", "result = false\n");
    assert_ne!(input, changed);
    assert!(prover.execute(&changed, "changed_path_answer").is_err());
    let changed = input.replace("request_digest = [7,", "request_digest = [8,");
    assert_ne!(input, changed);
    assert!(prover.execute(&changed, "changed_path_digest").is_err());
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn authenticated_paths_use_the_reserved_issuer_graph_only_in_graph_scope() {
    let Some(gate) = support::gate(
        "authenticated_paths_use_the_reserved_issuer_graph_only_in_graph_scope",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let credentials = [authenticated::canonical_sign(
        "<urn:a> <urn:p> <urn:b> .",
        0,
    )];
    let policy = authenticated::canonical_policy();
    let digest = [7; 32];
    let dataset = assemble_issuer_dataset(&credentials, &policy.trust_members, digest).unwrap();
    let document = &credentials[0].credential.document;
    let nquads =
        format!("{document}_:credential <{VERIFIED_ISSUER}> <urn:issuer> <{VERIFIED_ISSUERS}> .\n");
    let engine_dataset = sparq_core::Graph::load_dataset(&nquads, "nquads").unwrap();
    let evidence = EnvelopeWitness::default();
    let queries = [
        (
            format!("ASK {{ ?s <{VERIFIED_ISSUER}>+ <urn:issuer> }}"),
            false,
        ),
        (
            "ASK { ?s !<https://www.w3.org/2018/credentials#issuer> <urn:issuer> }".into(),
            false,
        ),
        (
            format!(
                "ASK {{
                GRAPH <{VERIFIED_ISSUERS}> {{
                    ?s <{VERIFIED_ISSUER}>+ <urn:issuer> .
                    ?s !<urn:unrelated> <urn:issuer> .
                    ?s <urn:missing>? ?s
                }}
                MINUS {{ ?s <urn:missing>? ?s }}
            }}"
            ),
            true,
        ),
    ];
    for (query, expected) in queries {
        let plan = lower(
            &query,
            Bounds {
                rows_per_table: 8,
                ..B
            },
        )
        .unwrap();
        let mut trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
        fixtures::assert_engine_on_graph(&query, &engine_dataset, &trace.result, &SuiteEncoder);
        assert_eq!(trace.result, ResultValue::Ask(expected), "{query}");
        let render = |trace: &Trace| {
            prover_toml_enveloped(
                &plan,
                &credentials,
                trace,
                digest,
                [3; 32],
                EnvelopeInput {
                    policy: &policy,
                    evidence: &evidence,
                    revealed: None,
                },
            )
            .unwrap()
        };
        let package = generate_enveloped(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let prover = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let input = render(&trace);
        prover.execute(&input, "issuer_scope").unwrap();

        let (i, node) = plan
            .nodes()
            .iter()
            .enumerate()
            .find(|(i, node)| {
                matches!(
                    node.operator,
                    Operator::Closed(
                        ClosedOperator::PathReach { .. } | ClosedOperator::PathNegated { .. }
                    )
                ) && (trace.tables[*i].rows.is_empty() != expected)
            })
            .unwrap();
        let table = &mut trace.tables[i].rows;
        if table.pop().is_none() {
            table.push(vec![Default::default(); node.output.variables.len()]);
        }
        assert!(prover
            .execute(&render(&trace), "changed_issuer_path_table")
            .is_err());
        let changed = input.replace(
            &format!("result = {expected}\n"),
            &format!("result = {}\n", !expected),
        );
        assert_ne!(input, changed);
        assert!(prover
            .execute(&changed, "changed_issuer_path_answer")
            .is_err());
        let changed = input.replace("request_digest = [7,", "request_digest = [8,");
        assert_ne!(input, changed);
        assert!(prover
            .execute(&changed, "changed_issuer_path_digest")
            .is_err());
    }
    support::complete(gate);
}
