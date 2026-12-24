#[allow(dead_code)]
#[path = "support/authenticated.rs"]
mod authenticated;
#[path = "support/fixture.rs"]
mod fixtures;
#[path = "../../sparq-zk-compose/tests/support/mod.rs"]
mod support;

use fixtures::{
    assert_digest_refused, assert_engine, assert_execution_refused, assert_result_refused, dataset,
    iri, FixtureEncoder, Workspace,
};
use sparq_zk_compose::driver::ProgramProver;
use sparq_zk_query::{
    capacity::Bounds,
    codegen::{generate_enveloped, generate_operator_fixture},
    credential::{assemble_issuer_dataset, SuiteEncoder, VERIFIED_ISSUER, VERIFIED_ISSUERS},
    credential_graphs::evaluate_cells_for_request,
    interp::{evaluate, evaluate_dataset, CredentialCells, EncodeTerm, ResultValue, Trace},
    lower::lower,
    plan::{Operator, Plan},
    plan_closed::{with_row_bounds, ClosedOperator},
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
const MIXED_NEGATION: &str = "<urn:a> <urn:p> <urn:b> .\n\
                             <urn:b> <urn:q> <urn:a> .\n\
                             <urn:a> <urn:r> <urn:c> .\n\
                             <urn:d> <urn:r> <urn:a> .\n";
const STAR: &str = "SELECT ?o { <urn:a> <urn:p>* ?o }";
const CASES: &[(&str, &str, usize)] = &[
    ("SELECT * { ?s <urn:p>/<urn:q> ?o }", DIAMOND, 2),
    (
        "SELECT ?o { <urn:d> (^(<urn:p>/<urn:q>)|^(<urn:p>/<urn:q>)) ?o }",
        DIAMOND,
        4,
    ),
    ("SELECT ?o { <urn:a> (<urn:p>|<urn:p>)+ ?o }", CYCLE, 2),
    ("SELECT ?s { ?s <urn:p>+ ?s }", CYCLE, 2),
    ("SELECT ?s ?o { ?s (<urn:p>+)? ?o }", LITERAL, 4),
    ("SELECT ?o { <urn:a> ((<urn:p>+)?)? ?o }", DIAMOND, 3),
    ("SELECT ?o { <urn:a> (<urn:p>+)? ?o }", LITERAL, 2),
    ("SELECT ?o { <urn:absent> (<urn:p>+)? ?o }", "", 1),
    ("SELECT ?o { <urn:missing> <urn:p>* ?o }", "", 1),
    ("SELECT ?s { ?s <urn:p>? <urn:missing> }", CYCLE, 1),
    ("SELECT ?s ?o { ?s <urn:p>? ?o }", LITERAL, 4),
    ("SELECT ?o { <urn:a> !<urn:p> ?o }", LITERAL, 1),
    ("SELECT ?s { ?s !<urn:p> \"2\" }", LITERAL, 0),
];

fn fixture(query: &str, rdf: &str, count: usize) -> (Plan, Vec<CredentialCells>, Trace) {
    fixture_at(query, rdf, count, B)
}

fn fixture_at(
    query: &str,
    rdf: &str,
    count: usize,
    bounds: Bounds,
) -> (Plan, Vec<CredentialCells>, Trace) {
    let plan = lower(query, bounds).unwrap_or_else(|e| panic!("{query}: {e}"));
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
    assert!(matches!(
        lower("ASK { ?s !() ?o }", B),
        Err(Error::Parse(_))
    ));
    for (query, expected) in [
        ("ASK { <urn:a> <urn:p>+ <urn:b> }", true),
        ("ASK { <urn:missing> <urn:p>* <urn:other> }", false),
        ("ASK { <urn:missing> <urn:p>? <urn:missing> }", true),
        ("ASK { VALUES ?s { <urn:missing> } ?s <urn:p>* ?o }", false),
        (
            "ASK { VALUES ?s { <urn:a> } FILTER EXISTS { ?s <urn:p>/<urn:p> <urn:a> } }",
            true,
        ),
        (
            "ASK { VALUES ?s { <urn:b> } FILTER EXISTS { ?s <urn:p>/<urn:p> <urn:a> } }",
            false,
        ),
    ] {
        let plan = lower(query, B).unwrap();
        let (data, _) = dataset(CYCLE);
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        assert_engine(query, CYCLE, &trace.result);
        assert_eq!(trace.result, ResultValue::Ask(expected));
    }
}

#[test]
fn nullable_sequences_keep_midpoint_multiplicity_and_endpoint_roles() {
    let chain = "<urn:a> <urn:p> <urn:b> .\n<urn:b> <urn:q> <urn:c> .\n\
                 <urn:c> <urn:q> <urn:d> .\n";
    for (query, count) in [
        ("SELECT ?y { <urn:a> <urn:p>*/<urn:q>* ?y }", 4),
        ("SELECT ?y { <urn:b> <urn:q>*/<urn:q>* ?y }", 6),
        ("SELECT ?y { <urn:a> <urn:p>?/<urn:q>? ?y }", 3),
        ("SELECT ?x { ?x <urn:p>?/<urn:q>* <urn:d> }", 4),
        ("SELECT ?x { ?x <urn:p>?/<urn:q>? ?x }", 4),
        ("SELECT ?y { <urn:x> <urn:p>*/<urn:q>* ?y }", 0),
        ("SELECT ?y { <urn:p> <urn:p>*/<urn:q>* ?y }", 0),
        ("SELECT ?y { <urn:x> (<urn:p>?|<urn:q>)+ ?y }", 1),
        ("SELECT ?y { <urn:x> (<urn:p>?/<urn:q>?)+ ?y }", 0),
        ("SELECT ?y { <urn:a> (<urn:p>?/<urn:q>?)+ ?y }", 4),
    ] {
        let bounds = Bounds {
            rows_per_table: 8,
            ..B
        };
        fixture_at(query, chain, count, bounds);
    }
    // The unconnected cycle contributes four other q* pairs. They must
    // never consume private suffix capacity for this one-row answer.
    fixture_at(
        "SELECT ?s ?o { ?s <urn:p>/<urn:q>* ?o }",
        "<urn:a> <urn:p> <urn:b> .\n<urn:c> <urn:q> <urn:d> .\n<urn:d> <urn:q> <urn:c> .\n",
        1,
        Bounds {
            rows_per_table: 1,
            ..B
        },
    );
}

#[test]
fn endpoint_filtering_checks_the_full_private_closure() {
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
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        assert_engine(query, rdf, &trace.result);
        assert!(trace
            .tables
            .iter()
            .any(|t| t.rows.len() > bounds.rows_per_table as usize));
    }
}

#[test]
fn unseeded_paths_keep_all_pairs_before_a_private_slice() {
    let chain = "<urn:a> <urn:p> <urn:b> .\n<urn:b> <urn:p> <urn:c> .\n";
    let separate = "<urn:a> <urn:p> <urn:b> .\n<urn:c> <urn:p> <urn:d> .\n";
    let bounds = Bounds {
        rows_per_table: 2,
        quads_per_credential: 2,
        ..B
    };
    for (path, rdf, pairs) in [
        ("<urn:p>+", CYCLE, 4),
        ("<urn:p>*", chain, 6),
        ("(<urn:p>?)+", chain, 6),
        ("<urn:p>?", separate, 6),
        ("(<urn:p>|^<urn:p>)+", chain, 9),
    ] {
        let query = format!("SELECT ?o {{ ?s {path} ?o }} ORDER BY ?s ?o LIMIT 2 OFFSET 2");
        let (data, vocabulary) = dataset(rdf);
        let plan = lower(&query, bounds).unwrap();
        let buckets = vec![2; plan.nodes().len()];
        let explicit = with_row_bounds(plan.clone(), bounds, &buckets).unwrap();
        for p in [&plan, &explicit] {
            let mut trace =
                evaluate(p, &data, &FixtureEncoder).unwrap_or_else(|e| panic!("{query}: {e}"));
            let answer = trace.release(p, &vocabulary, &FixtureEncoder).unwrap();
            fixtures::assert_engine_sequence(&query, rdf, &answer);
            assert_eq!(p.result_schema().capacity, 2);
            assert!(trace.tables.iter().any(|t| t.rows.len() == pairs));
        }
        let ask = format!("ASK {{ ?s {path} ?o }}");
        let plan = lower(&ask, bounds).unwrap();
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        assert_engine(&ask, rdf, &trace.result);
    }
}

#[test]
fn check_path_capacity() {
    let query = "SELECT ?s { ?s <urn:p>+ ?o } ORDER BY ?o ?s LIMIT 1";
    let bounds = Bounds {
        credentials: 4,
        quads_per_credential: 256,
        rows_per_table: 16,
    };
    let wide = lower(query, bounds).unwrap();
    let refused = Error::Capacity("path closure relation".into());
    assert_eq!(generate_enveloped(&wide).unwrap_err(), refused);
    assert_eq!(evaluate(&wide, &[], &FixtureEncoder).unwrap_err(), refused);
    let narrow = wide.with_credential_quad_bounds(&[1, 1, 1, 1]).unwrap();
    generate_enveloped(&narrow).unwrap();
    let pair_capacity = |plan: &Plan| {
        plan.nodes()
            .iter()
            .find(|n| {
                matches!(
                    n.operator,
                    Operator::Closed(ClosedOperator::PathReach { .. })
                )
            })
            .unwrap()
            .output
            .capacity
    };
    assert_eq!(pair_capacity(&narrow), 16);
    let unequal = narrow
        .clone()
        .with_credential_quad_bounds(&[1, 2, 1, 1])
        .unwrap();
    assert_eq!(pair_capacity(&unequal), 32);
    assert_ne!(unequal.hash(), narrow.hash());
    let restored = unequal.with_credential_quad_bounds(&[1; 4]).unwrap();
    assert_eq!(restored.hash(), narrow.hash());
    assert_eq!(
        restored.with_credential_quad_bounds(&[256; 4]).unwrap_err(),
        refused
    );
    let mut data = vec![];
    let mut rdf = String::new();
    for (start, end) in [('a', 'b'), ('b', 'c'), ('c', 'd'), ('d', 'a')] {
        let triple = format!("<urn:{start}> <urn:p> <urn:{end}> .\n");
        data.extend(dataset(&triple).0);
        rdf.push_str(&triple);
    }
    let trace = evaluate(&narrow, &data, &FixtureEncoder).unwrap();
    assert_engine(query, &rdf, &trace.result);
    assert!(trace.tables.iter().any(|table| table.rows.len() == 16));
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
    let star = lower(STAR, B).unwrap().hash();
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
            STAR,
            Bounds {
                rows_per_table: 8,
                ..B
            }
        )
        .unwrap()
        .hash(),
    );
    assert_eq!(
        lower("ASK { _:ordinary <urn:p>/<urn:q> ?o }", B)
            .unwrap()
            .hash(),
        lower("ASK { [] <urn:p>/<urn:q> ?o }", B).unwrap().hash(),
    );
}

#[test]
fn row_ceiling_does_not_change_equal_path_programs() {
    for (ceilings, rows) in [([5, 7], None), ([3, 4], Some(2)), ([5, 8], Some(4))] {
        let [a, b] = ceilings.map(|rows_per_table| {
            let bounds = Bounds {
                rows_per_table,
                ..B
            };
            let plan = lower(STAR, bounds).unwrap();
            match rows {
                Some(n) => {
                    let limits = vec![n; plan.nodes().len()];
                    with_row_bounds(plan, bounds, &limits).unwrap()
                }
                None => plan,
            }
        });
        assert_eq!(a.hash(), b.hash());
        assert_eq!(
            generate_enveloped(&a).unwrap(),
            generate_enveloped(&b).unwrap()
        );
        assert_eq!(
            generate_operator_fixture(&a).unwrap(),
            generate_operator_fixture(&b).unwrap()
        );
    }
    let default = lower(STAR, B).unwrap();
    let rows = vec![4; default.nodes().len()];
    let exact = with_row_bounds(default.clone(), B, &rows).unwrap();
    assert_eq!(default.hash(), exact.hash());
    let independent = with_row_bounds(
        default.clone(),
        Bounds {
            rows_per_table: 8,
            ..B
        },
        &rows,
    )
    .unwrap();
    assert_ne!(default.hash(), independent.hash());
    let rounded = lower(
        STAR,
        Bounds {
            quads_per_credential: 3,
            rows_per_table: 3,
            ..B
        },
    )
    .unwrap();
    assert_eq!(rounded.hash(), independent.hash());
    assert_eq!(
        generate_enveloped(&rounded).unwrap(),
        generate_enveloped(&independent).unwrap()
    );

    // Four possible input edges need a different bound check even though
    // both tables round to the same bucket.
    let expanded = lower(
        STAR,
        Bounds {
            rows_per_table: 3,
            ..B
        },
    )
    .unwrap();
    assert_ne!(expanded.hash(), independent.hash());
    assert_ne!(
        generate_enveloped(&expanded).unwrap(),
        generate_enveloped(&independent).unwrap()
    );
    let rdf = "<urn:a> <urn:p> <urn:b> .\n<urn:c> <urn:p> <urn:d> .\n\
               <urn:d> <urn:p> <urn:e> .\n<urn:e> <urn:p> <urn:f> .";
    let trace = evaluate(&expanded, &dataset(rdf).0, &FixtureEncoder).unwrap();
    assert_engine(STAR, rdf, &trace.result);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn equal_path_plans_execute_in_both_cache_orders() {
    use sparq_zk_query::method::Compiler;
    let Some(gate) = support::gate(
        "equal_path_plans_execute_in_both_cache_orders",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let policy = authenticated::canonical_policy();
    let credentials = [authenticated::canonical_sign(
        "<urn:a> <urn:p> <urn:b> .",
        0,
    )];
    let digest = [7; 32];
    let data = assemble_issuer_dataset(&credentials, &policy.trust_members, digest).unwrap();
    let evidence = EnvelopeWitness::default();
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let tables = lower(STAR, B).unwrap().nodes().len();
    for (ceilings, limits) in [([5, 7], None), ([3, 4], Some(2)), ([5, 8], Some(4))] {
        let limits = limits.map(|limit| vec![limit; tables]);
        for [first, second] in [ceilings, [ceilings[1], ceilings[0]]] {
            let root = tempfile::tempdir().unwrap();
            let compiler = Compiler::new(root.path(), &zk)
                .unwrap()
                .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"));
            let [a, b] = [first, second].map(|rows_per_table| {
                compiler
                    .prepare_with_table_rows(
                        STAR,
                        Bounds {
                            rows_per_table,
                            ..B
                        },
                        None,
                        Default::default(),
                        Default::default(),
                        limits.as_deref(),
                    )
                    .unwrap()
            });
            assert_eq!(a.plan.hash(), b.plan.hash());
            assert_eq!(a.verification_key, b.verification_key);
            let workspaces = std::fs::read_dir(root.path())
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(
                workspaces.len(),
                1,
                "both requests must use the cached program"
            );
            let package = generate_enveloped(&a.plan).unwrap();
            let prover = ProgramProver::new(workspaces[0].path(), &package.name).unwrap();
            for prepared in [a, b] {
                let plan = prepared.plan;
                let trace = evaluate_dataset(&plan, &data, &SuiteEncoder).unwrap();
                let input = prover_toml_enveloped(
                    &plan,
                    &credentials,
                    &trace,
                    digest,
                    [3; 32],
                    EnvelopeInput {
                        policy: &policy,
                        evidence: &evidence,
                        revealed: None,
                    },
                )
                .unwrap();
                prover.execute(&input, "cached_path").unwrap();
            }
        }
    }
    support::complete(gate);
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
    for (query, expected) in [
        (
            "SELECT ?o { <urn:a> !(<urn:p>|^<urn:q>) ?o }",
            &["urn:c", "urn:d"][..],
        ),
        (
            "SELECT ?o { <urn:a> !(<urn:q>|^<urn:p>) ?o }",
            &["urn:b", "urn:b", "urn:c", "urn:d"][..],
        ),
    ] {
        let (plan, data, trace) = fixture(query, MIXED_NEGATION, expected.len());
        assert_iri_bag(&trace.result, expected);
        execute(&plan, &data, trace);
    }
    // The corpus covers the plain forms. These exercise nested wiring and seed selection.
    for &(query, rdf, count) in &CASES[1..8] {
        let (plan, data, trace) = fixture(query, rdf, count);
        execute(&plan, &data, trace);
    }
    let (plan, data, trace) = fixture(
        "SELECT ?s { VALUES ?s { <urn:a> <urn:b> }
                     FILTER EXISTS { ?s <urn:p>/<urn:p> <urn:a> } }",
        CYCLE,
        1,
    );
    execute(&plan, &data, trace);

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
    assert_iri_bag(&trace.result, &["urn:a", "urn:a", "urn:b"]);
    execute(&plan, &data, trace);
    support::complete(gate);
}

fn assert_iri_bag(result: &ResultValue, expected: &[&str]) {
    let ResultValue::Select { variables, rows } = result else {
        panic!("expected SELECT");
    };
    assert_eq!(variables, &["o"]);
    let mut got = rows.iter().map(|r| r[0].enc).collect::<Vec<_>>();
    let mut expected = expected
        .iter()
        .map(|s| FixtureEncoder.encode(&iri(s)).unwrap().enc)
        .collect::<Vec<_>>();
    got.sort_unstable();
    expected.sort_unstable();
    assert_eq!(got, expected);
}

fn execute(plan: &Plan, data: &[CredentialCells], mut trace: Trace) {
    let package = generate_operator_fixture(plan).unwrap();
    let ws = Workspace::new(&package);
    let prover = ProgramProver::new(&ws.0, &package.name).unwrap();
    let render_at = |trace: &Trace, digest| {
        prover_toml(plan, data, &FixtureEncoder, trace, digest, [3; 32]).unwrap()
    };
    let render = |trace: &Trace| render_at(trace, [7; 32]);
    let input = render(&trace);
    prover.execute(&input, "path").unwrap();
    assert_result_refused(&prover, &trace, render);
    let alternate = evaluate_cells_for_request(plan, data, &FixtureEncoder, [8; 32]).unwrap();
    assert_digest_refused(&prover, &input, &render_at(&alternate, [8; 32]));
    assert!(trace.tables[plan.result_node() as usize]
        .rows
        .pop()
        .is_some());
    assert_execution_refused(
        &prover,
        &render(&trace),
        "missing_table_row",
        "operator length",
    );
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
    let render_at = |trace: &Trace, digest| {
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
    let render = |trace: &Trace| render_at(trace, digest);
    let package = generate_enveloped(&plan).unwrap();
    let ws = Workspace::new(&package);
    let prover = ProgramProver::new(&ws.0, &package.name).unwrap();
    let input = render(&trace);
    prover.execute(&input, "authenticated_path").unwrap();
    assert_result_refused(&prover, &trace, render);
    assert_digest_refused(&prover, &input, &render_at(&trace, [8; 32]));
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
        let render_at = |trace: &Trace, digest| {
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
        let render = |trace: &Trace| render_at(trace, digest);
        let package = generate_enveloped(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let prover = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let input = render(&trace);
        prover.execute(&input, "issuer_scope").unwrap();
        assert_result_refused(&prover, &trace, render);
        let alternate =
            assemble_issuer_dataset(&credentials, &policy.trust_members, [8; 32]).unwrap();
        let alternate = evaluate_dataset(&plan, &alternate, &SuiteEncoder).unwrap();
        assert_digest_refused(&prover, &input, &render_at(&alternate, [8; 32]));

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
    }
    support::complete(gate);
}

#[test]
fn eight_step_path_does_not_cap_dead_ends_at_the_answer_size() {
    use sparq_zk_query::capacity::OpeningProfile;
    use std::fmt::Write;
    let bounds = Bounds {
        credentials: 4,
        quads_per_credential: 256,
        rows_per_table: 64,
    };
    let query = "SELECT ?end { <urn:start> <urn:p>/<urn:q>/<urn:r>/<urn:s>/<urn:t>/<urn:u>/<urn:v>/<urn:w> ?end }";
    let plan = lower(query, bounds)
        .unwrap()
        .with_opening_profile(OpeningProfile::Wide);
    let mut rdf = "<urn:start> <urn:p> <urn:next> .\n".to_string();
    for n in 0..=bounds.rows_per_table {
        writeln!(rdf, "<urn:next> <urn:q> <urn:branch{n}> .").unwrap();
    }
    rdf.push_str(
        "<urn:branch0> <urn:r> <urn:3> .\n<urn:3> <urn:s> <urn:4> .\n\
         <urn:4> <urn:t> <urn:5> .\n<urn:5> <urn:u> <urn:6> .\n\
         <urn:6> <urn:v> <urn:7> .\n<urn:7> <urn:w> <urn:8> .\n",
    );
    let (data, _) = dataset(&rdf);
    let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
    assert_engine(query, &rdf, &trace.result);
    assert_eq!(trace.tables[plan.result_node() as usize].rows.len(), 1);
    generate_enveloped(&plan).unwrap();
    prover_toml(&plan, &data, &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
}

#[test]
fn fixed_path_existence_keeps_endpoint_correlations() {
    let rdf = "<urn:a> <urn:p> <urn:b> .\n<urn:b> <urn:q> <urn:c> .\n\
               <urn:c> <urn:r> <urn:d> .\n";
    let (data, _) = dataset(rdf);
    for (query, expected) in [
        ("ASK { <urn:a> <urn:p>/<urn:q>/<urn:r> ?end }", true),
        ("ASK { ?x <urn:p>/<urn:q>/<urn:r> ?x }", false),
        (
            "ASK { <urn:a> <urn:p>/<urn:q>/<urn:r> ?end FILTER(?end = <urn:d>) }",
            true,
        ),
        (
            "ASK { <urn:a> <urn:p>/<urn:q>/<urn:r> ?end FILTER(?end = <urn:a>) }",
            false,
        ),
    ] {
        let plan = lower(query, B).unwrap();
        let result = evaluate(&plan, &data, &FixtureEncoder).unwrap().result;
        assert_eq!(result, ResultValue::Ask(expected), "{query}");
        assert_engine(query, rdf, &result);
    }
}
