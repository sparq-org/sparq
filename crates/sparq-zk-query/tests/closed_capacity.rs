mod closed_native;
#[path = "support/mod.rs"]
mod support;
// Public per-table choices and exact overflow refusals.
use sparq_zk_query::{
    capacity::Bounds,
    credential::SuiteEncoder,
    credential_graphs as graphs,
    interp::{CredentialCells, EncodeTerm},
    plan::Operator,
    plan_closed::{with_row_bounds, ClosedOperator},
    Error,
};
fn bounds(rows_per_table: u32) -> Bounds {
    Bounds {
        credentials: 1,
        quads_per_credential: 64,
        rows_per_table,
    }
}
#[test]
fn selected_table_buckets_change_hash_and_source() {
    let p = graphs::lower("SELECT ?x {?s <urn:p> ?x}", bounds(4)).unwrap();
    let small = with_row_bounds(p.clone(), bounds(32), &vec![4; p.nodes().len()]).unwrap();
    let mut rows = vec![4; p.nodes().len()];
    rows[0] = 32;
    let wide = with_row_bounds(p, bounds(32), &rows).unwrap();
    assert_ne!(small.hash(), wide.hash());
    assert_ne!(
        sparq_zk_query::codegen::generate_operator_fixture(&small).unwrap(),
        sparq_zk_query::codegen::generate_operator_fixture(&wide).unwrap()
    );
}
#[test]
fn table_overflow_refuses_below_the_program_row_ceiling() {
    let p = graphs::lower("SELECT ?x {?s <urn:p> ?x}", bounds(4)).unwrap();
    let p = with_row_bounds(p.clone(), bounds(32), &vec![4; p.nodes().len()]).unwrap();
    let data = CredentialCells::supplied(
        (0..5)
            .map(|i| {
                [
                    SuiteEncoder
                        .encode(&oxrdf::NamedNode::new_unchecked(format!("urn:s{i}")).into())
                        .unwrap(),
                    SuiteEncoder
                        .encode(&oxrdf::NamedNode::new_unchecked("urn:p").into())
                        .unwrap(),
                    SuiteEncoder
                        .encode(&oxrdf::Literal::from(i).into())
                        .unwrap(),
                    Default::default(),
                ]
            })
            .collect(),
    );
    let error = graphs::evaluate_cells(&p, std::slice::from_ref(&data), &SuiteEncoder).unwrap_err();
    assert!(matches!(error,Error::Capacity(ref why) if why=="per-table operator output"));
    let wide = with_row_bounds(p.clone(), bounds(32), &vec![32; p.nodes().len()]).unwrap();
    assert_eq!(
        graphs::evaluate_cells(&wide, &[data], &SuiteEncoder)
            .unwrap()
            .tables[0]
            .rows
            .len(),
        5
    );
}
#[test]
fn invalid_and_incomplete_bucket_choices_refuse() {
    let p = graphs::lower("ASK {}", bounds(4)).unwrap();
    for rows in [vec![], vec![3; p.nodes().len()], vec![64; p.nodes().len()]] {
        assert!(matches!(
            with_row_bounds(p.clone(), bounds(32), &rows),
            Err(Error::Capacity(_))
        ));
    }
    // The FILTER of the body reads ?x, which an outer row can leave unbound,
    // so the body is evaluated for every outer row.
    let p = graphs::lower(
        "ASK { ?s <urn:p> ?z OPTIONAL { ?s <urn:r> ?x }
            FILTER NOT EXISTS {?s <urn:q> ?y FILTER(!BOUND(?x) || ?y = ?x)} }",
        bounds(4),
    )
    .unwrap();
    assert!(matches!(
        with_row_bounds(p.clone(), bounds(32), &vec![32; p.nodes().len()]),
        Err(Error::Capacity(_))
    ));
}

#[test]
fn exists_row_bounds_preserve_compiled_capture_inputs() {
    use sparq_zk_query::{
        interp::{evaluate, ResultValue},
        lower::lower,
        plan_closed::exists_row_bounds,
    };
    let base = Bounds {
        quads_per_credential: 4,
        ..bounds(4)
    };
    for query in [
        "ASK { VALUES ?x { 1 } FILTER EXISTS { FILTER(?x = 1) } }",
        "ASK { FILTER EXISTS { VALUES ?x { 1 } } }",
        "ASK { VALUES ?x { 1 } FILTER EXISTS {
            VALUES ?y { 1 } FILTER EXISTS { FILTER(?x = ?y) }
        } }",
    ] {
        let plan = lower(query, base).unwrap();
        for body in [4, 8] {
            let request = Bounds {
                rows_per_table: body,
                ..base
            };
            let rows = exists_row_bounds(&plan, 4, body);
            assert_eq!(rows[plan.result_node() as usize], 4);
            assert!(rows.contains(&body));
            let shaped = with_row_bounds(plan.clone(), request, &rows).unwrap();
            let trace = evaluate(&shaped, &[], &SuiteEncoder).unwrap();
            assert_eq!(trace.result, ResultValue::Ask(true), "{query}");
        }

        // Explicitly widening every table still requires matching captures.
        let wide = vec![base.rows_per_table; plan.nodes().len()];
        assert_eq!(
            with_row_bounds(plan, base, &wide).unwrap_err(),
            Error::Capacity("EXISTS row bucket requires matching capture skeleton".into())
        );
    }
}

#[test]
fn optional_exists_requires_a_branch_for_each_left_slot() {
    let plan = graphs::lower(
        "SELECT ?s ?y { ?s <urn:p> ?z OPTIONAL { ?s <urn:o> ?x } OPTIONAL {
            ?s <urn:q> ?y FILTER EXISTS { ?s <urn:r> ?x }
        } }",
        bounds(4),
    )
    .unwrap();
    // An outer row can leave ?x unbound, so the condition is tested once for
    // every row of the first OPTIONAL.
    let left = plan
        .nodes()
        .iter()
        .find_map(|n| match n.operator {
            Operator::Closed(ClosedOperator::Capture { input, .. }) => Some(input as usize),
            _ => None,
        })
        .unwrap();
    let mut rows = vec![4; plan.nodes().len()];
    with_row_bounds(plan.clone(), bounds(8), &rows).unwrap();
    // Widening only the left scan would leave its last occurrences unchecked.
    // Shrinking it would leave captures addressing nonexistent slots.
    for bound in [8, 2] {
        rows[left] = bound;
        assert_eq!(
            with_row_bounds(plan.clone(), bounds(8), &rows).unwrap_err(),
            Error::Capacity("OPTIONAL row bucket requires matching capture skeleton".into())
        );
    }
}

#[test]
fn wide_join_executes_and_rejects_a_consistent_missing_pair() {
    use sparq_zk_query::{
        codegen,
        interp::{ResultValue, Trace},
        plan::Operator,
        plan_closed::ClosedOperator as C,
        witness_closed,
    };
    let Some(gate) = support::gate("wide join inverse map execution", &["nargo"]) else {
        return;
    };
    let request = Bounds {
        credentials: 1,
        quads_per_credential: 17,
        rows_per_table: 32,
    };
    let p = graphs::lower(
        "SELECT ?s ?x ?y {?s <urn:p> ?x; <urn:q> ?y}",
        Bounds {
            rows_per_table: 4,
            ..request
        },
    )
    .unwrap();
    let limits = p
        .nodes()
        .iter()
        .map(|n| {
            if matches!(
                n.operator,
                Operator::Join(..) | Operator::Closed(C::DatasetScan { .. })
            ) {
                32
            } else {
                4
            }
        })
        .collect::<Vec<_>>();
    let p = with_row_bounds(p, request, &limits).unwrap();
    assert_eq!(p.capacity().quads_per_credential, 32);
    let join = p
        .nodes()
        .iter()
        .position(|n| matches!(n.operator, Operator::Join(..)))
        .unwrap();
    let iri = |s: &str| {
        SuiteEncoder
            .encode(&oxrdf::NamedNode::new_unchecked(s).into())
            .unwrap()
    };
    let number = |n: i32| {
        SuiteEncoder
            .encode(&oxrdf::Literal::from(n).into())
            .unwrap()
    };
    let data = [CredentialCells::supplied(vec![
        [iri("urn:s1"), iri("urn:p"), number(1), Default::default()],
        [iri("urn:s1"), iri("urn:q"), number(2), Default::default()],
        [iri("urn:s2"), iri("urn:p"), number(3), Default::default()],
        [iri("urn:s2"), iri("urn:q"), number(4), Default::default()],
    ])];
    let trace = graphs::evaluate_cells_for_request(&p, &data, &SuiteEncoder, [7; 32]).unwrap();
    let ResultValue::Select { rows, .. } = &trace.result else {
        panic!("SELECT")
    };
    assert_eq!(rows.len(), 2);
    let released_number = |n| {
        let mut cell = number(n);
        cell.key_class = 0;
        cell.key = [0; 32];
        cell
    };
    assert!(rows.contains(&vec![iri("urn:s1"), released_number(1), released_number(2),]));
    assert!(rows.contains(&vec![iri("urn:s2"), released_number(3), released_number(4),]));
    let package = codegen::generate_operator_fixture(&p).unwrap();
    let workspace = closed_native::Workspace::new(&package);
    let render = |t: &Trace| {
        witness_closed::operator_prover_toml(&p, &data, &SuiteEncoder, t, [7; 32], [3; 32]).unwrap()
    };
    let execute = |text: &str, tag: &str| {
        std::fs::write(
            workspace
                .0
                .path()
                .join(&package.name)
                .join(format!("Prover_{tag}.toml")),
            text,
        )
        .unwrap();
        let output = support::live_tool(&gate, "nargo")
            .args([
                "execute",
                "--inliner-aggressiveness",
                "0",
                "--package",
                &package.name,
                "--prover-name",
                &format!("Prover_{tag}"),
                tag,
            ])
            .current_dir(workspace.0.path())
            .output()
            .unwrap();
        if !output.status.success() {
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("Assertion failed:"),
                "unexpected native failure: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        output
    };
    let input = render(&trace);
    let honest = execute(&input, "wide_honest");
    assert!(
        honest.status.success(),
        "{}{}",
        String::from_utf8_lossy(&honest.stdout),
        String::from_utf8_lossy(&honest.stderr)
    );
    // Keep every table and the released result intact. Only the private
    // pair for the first output row points outside the active input.
    let prefix = format!("closed_pairs_{join} = ");
    let line = input.lines().find(|l| l.starts_with(&prefix)).unwrap();
    let mut pairs: Vec<[u32; 2]> = serde_json::from_str(&line[prefix.len()..]).unwrap();
    pairs[0][0] = request.rows_per_table;
    let replacement = format!("{prefix}{}", serde_json::to_string(&pairs).unwrap());
    let rejected = execute(&input.replacen(line, &replacement, 1), "wide_changed_pair");
    assert!(!rejected.status.success());
    let diagnostic = String::from_utf8_lossy(&rejected.stderr);
    assert!(diagnostic.contains("join pair index"), "{diagnostic}");

    let mut missing = trace.clone();
    missing.tables[join].rows.pop();
    missing.tables[p.result_node() as usize].rows.pop();
    let ResultValue::Select { rows, .. } = &mut missing.result else {
        unreachable!()
    };
    rows.pop();
    let text = render(&missing);
    let line = text.lines().find(|l| l.starts_with(&prefix)).unwrap();
    let mut pairs: Vec<[u32; 2]> = serde_json::from_str(&line[prefix.len()..]).unwrap();
    for pair in &mut pairs[1..] {
        *pair = [0, 0];
    }
    let replacement = format!("{prefix}{}", serde_json::to_string(&pairs).unwrap());
    let text = text.replacen(line, &replacement, 1);
    let rejected = execute(&text, "wide_missing_pair");
    assert!(!rejected.status.success());
    let diagnostic = format!(
        "{}{}",
        String::from_utf8_lossy(&rejected.stdout),
        String::from_utf8_lossy(&rejected.stderr)
    );
    assert!(diagnostic.contains("operator length"), "{diagnostic}");
    support::complete(gate);
}
