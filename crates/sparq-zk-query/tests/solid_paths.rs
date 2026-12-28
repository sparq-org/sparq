//! Consumer target queries over complete authenticated credential snapshots.
mod closed_native;
#[path = "support/mod.rs"]
mod support;
#[path = "support/witness.rs"]
mod witness;
use sparq_zk_query::{
    answer::Answer,
    capacity::Bounds,
    codegen,
    credential::{Credential, SuiteEncoder},
    credential_graphs as graphs,
    interp::{Cell, ResultValue, Trace},
    plan::{Operator, Plan},
    plan_closed::{self, ClosedOperator, Predicate},
    witness_closed,
};
use std::path::Path;
const DIGEST: [u8; 32] = [7; 32];
const OTHER: &str = "urn:fictional:other-subject";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const ISSUERS: [&str; 6] = [
    "urn:fictional:insurance-quote:licensing",
    "urn:fictional:insurance-quote:claims-register",
    "urn:fictional:trial-eligibility:practice",
    "urn:fictional:recycled-content:tier",
    "urn:fictional:recycled-content:tier-2",
    "urn:fictional:recycled-content:tier-3",
];
const TARGETS: [&str; 6] = [
    "insurance-count",
    "insurance-closed",
    "trial-eligibility",
    "recycled-min",
    "recycled-sum",
    "recycled-having",
];
fn registry() -> Vec<(oxrdf::NamedNode, sparq_zk::sig::PublicKey)> {
    ISSUERS
        .iter()
        .enumerate()
        .map(|(i, s)| {
            (
                oxrdf::NamedNode::new_unchecked(*s),
                sparq_zk::sig::SecretKey::from_seed(19 + i as u64).public_key(),
            )
        })
        .collect()
}
fn issuer_root() -> [u8; 32] {
    sparq_zk::field::field_to_be_bytes_32(
        &sparq_zk_compose::issuer::key_set_root(
            &registry().into_iter().map(|(_, k)| k).collect::<Vec<_>>(),
            4,
        )
        .unwrap(),
    )
}
fn sign(source: String, issuer: usize, salt: u64) -> Credential {
    let key = sparq_zk::sig::SecretKey::from_seed(19 + issuer as u64);
    let credential = closed_native::canonical_credential(&source, ISSUERS[issuer], &key, salt);
    Credential {
        credential,
        issuer: key.public_key(),
        issuer_index: issuer as u64,
        issuer_siblings: sparq_zk_compose::issuer::key_membership_witness(
            &registry().into_iter().map(|(_, k)| k).collect::<Vec<_>>(),
            4,
            issuer as u64,
        )
        .unwrap(),
    }
}
fn lit(v: impl std::fmt::Display, ty: &str) -> String {
    format!("\"{v}\"^^<{XSD}{ty}>")
}
fn fact(s: &str, p: &str, v: &str) -> String {
    format!("<{s}> <{p}> {v} .\n")
}
fn fixtures(target: &str, case: &str) -> Vec<Credential> {
    let owner = if target == "trial-eligibility" {
        "urn:fictional:trial-eligibility:owner"
    } else {
        "urn:fictional:insurance-quote:owner"
    };
    let period = |start: &str, end: &str| {
        fact(
            owner,
            "https://w3id.org/jeswr/awp#periodStart",
            &lit(start, "date"),
        ) + &fact(
            owner,
            "https://w3id.org/jeswr/awp#periodEnd",
            &lit(end, "date"),
        )
    };
    let data = if target.starts_with("insurance") {
        let years = fact(
            owner,
            "urn:claim:licence.years",
            &lit(if case == "years" { 4 } else { 12 }, "integer"),
        );
        let points = fact(
            owner,
            "urn:claim:licence.points",
            &lit(if case == "points" { 4 } else { 0 }, "integer"),
        );
        let mut lic = points;
        let mut reg = String::new();
        if case == "licence-other-issuer" {
            reg += &years;
        } else {
            lic += &years;
        }
        if target == "insurance-count" {
            let count = fact(
                owner,
                "urn:claim:claims.five-year-count",
                &lit(if case == "count" { 1 } else { 0 }, "integer"),
            );
            if case == "register-other-issuer" {
                lic += &count;
            } else {
                reg += &count;
            }
            reg += &fact(
                owner,
                "urn:claim:claims.five-year-complete",
                &lit(case != "complete", "boolean"),
            );
        } else {
            let dates = period(
                if case == "start" {
                    "2021-11-14"
                } else {
                    "2021-11-13"
                },
                if case == "end" {
                    "2026-11-12"
                } else {
                    "2026-11-13"
                },
            );
            if case == "register-other-issuer" {
                lic += &dates;
            } else {
                reg += &dates;
            }
            if case == "other-claim" {
                // An in-period claim about another subject never correlates.
                reg += &fact(OTHER, "urn:claim:claims.claim", "<urn:claim:2>");
                reg += &fact(
                    "urn:claim:2",
                    "urn:claim:claims.date",
                    &lit("2024-03-02", "date"),
                );
            }
            if case == "claim" || case == "old-claim" {
                reg += &fact(owner, "urn:claim:claims.claim", "<urn:claim:1>");
                reg += &fact(
                    "urn:claim:1",
                    "urn:claim:claims.date",
                    &lit(
                        if case == "old-claim" {
                            "2021-11-12"
                        } else {
                            "2024-03-02"
                        },
                        "date",
                    ),
                );
            }
        }
        vec![sign(lic, 0, 0), sign(reg, 1, 1)]
    } else if target == "trial-eligibility" {
        let mut data = fact(
            owner,
            "urn:claim:trial.age",
            &lit(
                if case == "young" {
                    17
                } else if case == "old" {
                    66
                } else {
                    45
                },
                "integer",
            ),
        );
        data += &fact(
            owner,
            "urn:claim:trial.diagnosis",
            if case == "diagnosis" {
                "\"condition-b\""
            } else {
                "\"condition-a\""
            },
        );
        if case == "diagnoses" {
            // Honest-looking extra claims that widen the outer rows past R4.
            for i in 0..4 {
                data += &fact(
                    owner,
                    "urn:claim:trial.diagnosis",
                    &format!("\"condition-{i}\""),
                );
            }
        }
        data += &period(
            if case == "start" {
                "2026-11-02"
            } else {
                "2026-11-01"
            },
            if case == "end" {
                "2026-11-12"
            } else {
                "2026-11-13"
            },
        );
        // "other-excluded" moves an excluded medicine to another subject, so it
        // never correlates with the owner's row.
        data += &fact(
            if case == "other-excluded" {
                OTHER
            } else {
                owner
            },
            "urn:claim:trial.medications",
            if case == "excluded" || case == "other-excluded" {
                "\"excluded-x\""
            } else if case == "excluded-lang" {
                "\"excluded-x\"@en"
            } else if case == "excluded-typed" {
                "\"excluded-x\"^^<http://www.w3.org/2001/XMLSchema#token>"
            } else {
                "\"medicine-a\""
            },
        );
        if case == "medicines" {
            for i in 1..32 {
                data += &fact(
                    owner,
                    "urn:claim:trial.medications",
                    &format!("\"medicine-{i}\""),
                );
            }
        }
        vec![sign(data, 2, 0)]
    } else {
        let mut data = vec![];
        for i in 0..if case == "empty" {
            0
        } else if case == "two-suppliers" {
            2
        } else {
            3
        } {
            let mass = target == "recycled-sum" || target == "recycled-having";
            let mut rdf = fact(
                "urn:fictional:recycled-content:lot",
                if mass {
                    "urn:claim:material.recycled-mass"
                } else {
                    "urn:claim:material.recycled-fraction"
                },
                &lit(
                    if mass {
                        if case == "below" && i == 2 {
                            "110.0"
                        } else {
                            ["200.0", "180.0", "150.0"][i]
                        }
                    } else if case == "below" && i == 0 {
                        "0.29"
                    } else {
                        ["0.35", "0.40", "0.38"][i]
                    },
                    "decimal",
                ),
            );
            if !mass && case == "fourth-figure" && i == 0 {
                rdf += &fact(
                    "urn:fictional:recycled-content:lot",
                    "urn:claim:material.recycled-fraction",
                    &lit("0.36", "decimal"),
                );
            }
            data.push(sign(rdf, 3 + i, i as u64));
        }
        if case == "fourth-figure" && matches!(target, "recycled-sum" | "recycled-having") {
            data.push(sign(
                fact(
                    "urn:fictional:recycled-content:lot",
                    "urn:claim:material.recycled-mass",
                    &lit("50.0", "decimal"),
                ),
                3,
                13,
            ));
        }
        data
    };
    graphs::canonical_credentials(data).unwrap()
}

fn canonical_fixtures(
    target: &str,
    case: &str,
) -> (
    Vec<Credential>,
    sparq_zk_query::envelope_policy::PolicyInput,
) {
    use sparq_zk_query::envelope_policy::TrustMember;
    let mut policy = closed_native::canonical_policy();
    policy.trust_members.clear();
    let data = fixtures(target, case);
    for credential in &data {
        let quads = oxttl::NQuadsParser::new()
            .for_slice(credential.credential.document.as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let issuer = quads
            .iter()
            .find(|q| q.predicate.as_str() == graphs::ISSUER)
            .unwrap();
        let oxrdf::Term::NamedNode(issuer) = &issuer.object else {
            panic!("issuer IRI")
        };
        policy.trust_members.push(TrustMember {
            issuer: issuer.clone(),
            verification_method: oxrdf::NamedNode::new_unchecked("urn:method"),
            key: credential.issuer,
        });
    }
    (data, policy)
}

#[test]
fn canonical_renderer_executes_all_six_solid_targets() {
    let Some(gate) = support::gate(
        "canonical_renderer_executes_all_six_solid_targets",
        &["nargo"],
    ) else {
        return;
    };
    for target in TARGETS {
        let (plan, data, policy, trace) = canonical_case(target, Size::Small);
        let render = |trace: &Trace| canonical_toml(&plan, &data, &policy, trace);
        let input = render(&trace);
        let package = codegen::generate(&plan).unwrap();
        let source = &package.files[&format!("{}/src/main.nr", package.name)];
        let signature = source
            .split("fn main(\n")
            .nth(1)
            .unwrap()
            .split(") {")
            .next()
            .unwrap();
        let mut names = std::collections::BTreeSet::new();
        for line in input.lines() {
            let (name, _) = line.split_once(" = ").unwrap();
            assert!(
                names.insert(name),
                "duplicate {target} witness field {name}"
            );
        }
        assert_target_reads(target, &plan, &names);
        for line in signature.lines() {
            let (name, _) = line.trim().split_once(':').unwrap();
            assert!(
                names.contains(name),
                "{target} missing witness field {name}"
            );
        }
        let workspace = closed_native::Workspace::new(&package);
        execute(
            &gate,
            workspace.0.path(),
            &package.name,
            &input,
            "canonical_target",
        )
        .unwrap_or_else(|e| panic!("{target}: {e}"));
        let mut altered = trace.clone();
        alter_result(target, &mut altered);
        assert_ne!(altered.result, trace.result, "{target}");
        assert!(
            execute(
                &gate,
                workspace.0.path(),
                &package.name,
                &render(&altered),
                "canonical_wrong_result"
            )
            .is_err(),
            "{target}"
        );
        eprintln!("canonical target {target}: complete witness and execution accepted; altered result refused");
    }
    support::complete(gate);
}
#[derive(Clone, Copy, PartialEq)]
enum Size {
    /// Small native buckets.
    Small,
    /// The 4 x 64 snapshot capacity.
    Full,
    /// The per-request buckets a receiver chooses for each target.
    Request,
}
/// The canonical (production) plan for `target` at `size`.
fn canonical_plan(target: &str, size: Size) -> Plan {
    let credentials = fixtures(target, "honest").len() as u32;
    let recycled = target.starts_with("recycled-");
    let (bounds, quads) = match size {
        Size::Small => (
            Bounds {
                credentials: if recycled { 4 } else { credentials },
                quads_per_credential: 8,
                rows_per_table: if recycled { 4 } else { 2 },
            },
            None,
        ),
        Size::Full => (
            Bounds {
                credentials: 4,
                quads_per_credential: 64,
                rows_per_table: 4,
            },
            None,
        ),
        Size::Request if recycled => (
            Bounds {
                credentials: 4,
                quads_per_credential: 16,
                rows_per_table: 4,
            },
            None,
        ),
        Size::Request if target == "trial-eligibility" => (
            Bounds {
                credentials: 1,
                quads_per_credential: 64,
                rows_per_table: 32,
            },
            None,
        ),
        Size::Request => (
            Bounds {
                credentials: 2,
                quads_per_credential: 64,
                rows_per_table: 16,
            },
            Some([16, 64]),
        ),
    };
    let plan = sparq_zk_query::lower::lower(&query(target), bounds).unwrap();
    let plan = match quads {
        Some(q) => plan.with_credential_quad_bounds(&q).unwrap(),
        None => plan,
    };
    // Request buckets size the NOT EXISTS body for the complete list and the
    // outer tables for the single subject.
    if size == Size::Request && matches!(target, "insurance-closed" | "trial-eligibility") {
        let rows = plan_closed::exists_row_bounds(&plan, 4, bounds.rows_per_table);
        plan_closed::with_row_bounds(plan, bounds, &rows).unwrap()
    } else {
        plan
    }
}
/// The canonical program for `target` at `size` with its honest witness.
fn canonical_case(
    target: &str,
    size: Size,
) -> (
    Plan,
    Vec<Credential>,
    sparq_zk_query::envelope_policy::PolicyInput,
    Trace,
) {
    use sparq_zk_query::{credential::assemble_issuer_dataset, interp::evaluate_dataset};
    let (data, policy) = canonical_fixtures(target, "honest");
    let plan = canonical_plan(target, size);
    let dataset = assemble_issuer_dataset(&data, &policy.trust_members, DIGEST).unwrap();
    let trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
    assert_eq!(released_for(target, &trace.result), Some(true), "{target}");
    assert_eq!(engine(target, &data), Some(true), "{target}");
    (plan, data, policy, trace)
}
fn canonical_toml(
    plan: &Plan,
    data: &[Credential],
    policy: &sparq_zk_query::envelope_policy::PolicyInput,
    trace: &Trace,
) -> String {
    use sparq_zk_query::witness::{prover_toml_enveloped, EnvelopeInput, EnvelopeWitness};
    prover_toml_enveloped(
        plan,
        data,
        trace,
        DIGEST,
        [3; 32],
        EnvelopeInput {
            policy,
            evidence: &EnvelopeWitness::default(),
            revealed: None,
        },
    )
    .unwrap()
}
fn query(target: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("tests/fixtures/solid_paths/{target}.rq")),
    )
    .unwrap()
}
fn bounds() -> Bounds {
    Bounds {
        credentials: 4,
        quads_per_credential: 64,
        rows_per_table: 32,
    }
}
fn prepare(target: &str, full: bool) -> Plan {
    prepare_query(target, &query(target), full)
}
fn prepare_query(target: &str, text: &str, full: bool) -> Plan {
    let request = if full {
        bounds()
    } else {
        Bounds {
            credentials: if target.starts_with("insurance-") {
                2
            } else if target == "trial-eligibility" {
                1
            } else {
                4
            },
            quads_per_credential: 8,
            rows_per_table: 32,
        }
    };
    // The receiver chooses these table buckets from the public query/profile.
    // Lower at the outer-row bound so EXISTS emits exactly its capture slots.
    let small = if full || target.starts_with("recycled-") {
        4
    } else {
        2
    };
    let p = graphs::lower(
        text,
        Bounds {
            rows_per_table: small,
            ..request
        },
    )
    .unwrap();
    let rows =
        p.nodes()
            .iter()
            .map(|node| {
                if full
                    && node.output.variables.iter().any(|v| {
                        matches!(p.variable_names()[*v as usize].as_str(), "c" | "d" | "m")
                    })
                {
                    32
                } else {
                    small
                }
            })
            .collect::<Vec<_>>();
    let p = sparq_zk_query::plan_closed::with_row_bounds(p, request, &rows).unwrap();
    let p = graphs::bind_issuer_registry(p, &registry()).unwrap();
    if full {
        p
    } else {
        let quad_bounds = if target == "insurance-closed" {
            vec![8, 8]
        } else if target == "trial-eligibility" {
            vec![8]
        } else {
            vec![8; p.capacity().credentials as usize]
        };
        p.with_credential_quad_bounds(&quad_bounds).unwrap()
    }
}

fn cases(target: &str) -> Vec<(&str, Option<bool>)> {
    let mut out = vec![("honest", Some(true))];
    let names: &[&str] = match target {
        "insurance-count" => &["years", "points", "count", "complete"],
        "insurance-closed" => &["years", "points", "start", "end", "claim"],
        "trial-eligibility" => &["young", "old", "diagnosis", "start", "end", "excluded"],
        _ => &["below", "two-suppliers", "fourth-figure", "empty"],
    };
    out.extend(names.iter().map(|s| (*s, Some(false))));
    if target.starts_with("insurance") {
        out.extend([
            ("licence-other-issuer", None),
            ("register-other-issuer", None),
        ]);
    }
    if target == "insurance-closed" {
        out.extend([("old-claim", Some(true)), ("other-claim", Some(true))]);
    }
    if target == "trial-eligibility" {
        out.push(("other-excluded", Some(true)));
    }
    out
}
fn released_cell(term: oxrdf::Term) -> sparq_zk_query::interp::Cell {
    let ResultValue::Select { rows, .. } = (Answer::Select {
        variables: vec!["result".into()],
        rows: vec![vec![Some(term)]],
    })
    .encode(&SuiteEncoder)
    .unwrap() else {
        unreachable!("SELECT answer")
    };
    rows[0][0]
}
fn released(result: &ResultValue) -> Option<bool> {
    let ResultValue::Select { variables, rows } = result else {
        panic!("SELECT result")
    };
    assert_eq!(variables, &["result"]);
    if rows.is_empty() {
        return None;
    }
    assert_eq!(rows.len(), 1);
    for value in [false, true] {
        let expected = released_cell(oxrdf::Literal::from(value).into());
        if rows[0][0] == expected {
            return Some(value);
        }
    }
    panic!("noncanonical released boolean: {rows:?}")
}
fn released_for(target: &str, result: &ResultValue) -> Option<bool> {
    if target != "recycled-having" {
        return released(result);
    }
    let ResultValue::Select { variables, rows } = result else {
        panic!("SELECT result");
    };
    assert_eq!(variables, &["lot"]);
    if rows.is_empty() {
        return Some(false);
    }
    assert_eq!(
        rows,
        &vec![vec![released_cell(
            oxrdf::NamedNode::new_unchecked("urn:fictional:recycled-content:lot").into()
        )]]
    );
    Some(true)
}
fn alter_result(target: &str, trace: &mut Trace) {
    let ResultValue::Select { rows, .. } = &mut trace.result else {
        unreachable!()
    };
    if target == "recycled-having" {
        if rows.is_empty() {
            rows.push(vec![released_cell(
                oxrdf::NamedNode::new_unchecked("urn:fictional:recycled-content:lot").into(),
            )]);
        } else {
            rows.clear();
        }
    } else {
        let truth = released_cell(oxrdf::Literal::from(true).into());
        if rows.is_empty() {
            rows.push(vec![truth]);
        } else {
            let value = rows[0][0] == truth;
            rows[0][0] = released_cell(oxrdf::Literal::from(!value).into());
        }
    }
}
fn engine(target: &str, data: &[Credential]) -> Option<bool> {
    let mut rdf = String::new();
    for (i, c) in data.iter().enumerate() {
        for q in oxttl::NQuadsParser::new().for_slice(c.credential.document.as_bytes()) {
            let q = q.unwrap();
            rdf += &format!(
                "{} {} {} .\n{} {} {} _:g{i} .\n",
                q.subject, q.predicate, q.object, q.subject, q.predicate, q.object
            );
            if q.predicate.as_str() == graphs::ISSUER {
                rdf += &format!(
                    "_:g{i} <{}> {} <{}> .\n",
                    graphs::VERIFIED_ISSUER,
                    q.object,
                    sparq_zk_query::credential::VERIFIED_ISSUERS
                );
            }
        }
    }
    let graph = sparq_core::Graph::load_dataset(&rdf, "nquads").unwrap();
    let result: serde_json::Value =
        serde_json::from_str(&sparq_engine::query_json(&graph, &query(target)).unwrap()).unwrap();
    let rows = result["results"]["bindings"].as_array().unwrap();
    if target == "recycled-having" {
        if !rows.is_empty() {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["lot"]["type"], "uri");
            assert_eq!(
                rows[0]["lot"]["value"],
                "urn:fictional:recycled-content:lot"
            );
        }
        Some(!rows.is_empty())
    } else if rows.is_empty() {
        None
    } else {
        assert_eq!(rows.len(), 1);
        Some(rows[0]["result"]["value"] == "true")
    }
}
fn predicates(p: &Plan) -> Vec<&Predicate> {
    p.nodes()
        .iter()
        .filter_map(|n| match &n.operator {
            Operator::Closed(
                ClosedOperator::BindBoolean { predicate, .. }
                | ClosedOperator::Filter { predicate, .. },
            ) => Some(predicate),
            _ => None,
        })
        .collect()
}
fn semi_join(p: &Predicate) -> bool {
    match p {
        Predicate::SemiJoin(_) => true,
        Predicate::Not(a) => semi_join(a),
        Predicate::And(a, b) | Predicate::Or(a, b) => semi_join(a) || semi_join(b),
        _ => false,
    }
}
fn membership(p: &Predicate) -> bool {
    match p {
        Predicate::Membership { .. } => true,
        Predicate::Not(a) => membership(a),
        Predicate::And(a, b) | Predicate::Or(a, b) => membership(a) || membership(b),
        _ => false,
    }
}
#[test]
fn canonical_membership_matches_only_the_same_term() {
    let Some(gate) = support::gate(
        "canonical_membership_matches_only_the_same_term",
        &["nargo"],
    ) else {
        return;
    };
    use sparq_zk_query::{credential::assemble_issuer_dataset, interp::evaluate_dataset};
    let target = "trial-eligibility";
    let plan = canonical_plan(target, Size::Small);
    assert!(predicates(&plan).into_iter().any(membership));
    let package = codegen::generate(&plan).unwrap();
    let workspace = closed_native::Workspace::new(&package);
    // Same lexical form, different term: a language tag or a non-string type.
    // Credential openings carry no language tags, so that case is host-only.
    for (case, expected) in [
        ("excluded", false),
        ("excluded-lang", true),
        ("excluded-typed", true),
    ] {
        let (data, policy) = canonical_fixtures(target, case);
        let dataset = assemble_issuer_dataset(&data, &policy.trust_members, DIGEST).unwrap();
        let trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
        assert_eq!(
            released_for(target, &trace.result),
            Some(expected),
            "{case}"
        );
        assert_eq!(engine(target, &data), Some(expected), "engine {case}");
        if case == "excluded-lang" {
            continue;
        }
        execute(
            &gate,
            workspace.0.path(),
            &package.name,
            &canonical_toml(&plan, &data, &policy, &trace),
            "membership",
        )
        .unwrap_or_else(|e| panic!("{case}: {e}"));
        let mut altered = trace.clone();
        alter_result(target, &mut altered);
        assert!(execute(
            &gate,
            workspace.0.path(),
            &package.name,
            &canonical_toml(&plan, &data, &policy, &altered),
            "membership_altered",
        )
        .is_err());
    }
    support::complete(gate);
}
/// Comparing an integer with a plain string raises an expression error.
/// An IRI comparison returns false. Negation and BIND distinguish them.
#[test]
fn membership_controls_with_a_typed_column() {
    let Some(gate) = support::gate("membership_controls_with_a_typed_column", &["nargo"]) else {
        return;
    };
    let data = vec![sign(fact("urn:s", "urn:p", &lit(5, "integer")), 0, 0)];
    let plan = |text: &str| {
        let p = graphs::lower(
            text,
            Bounds {
                credentials: 1,
                quads_per_credential: 8,
                rows_per_table: 2,
            },
        )
        .unwrap();
        graphs::bind_issuer_registry(p, &registry()).unwrap()
    };
    let engine_rows = |text: &str| {
        let mut rdf = String::new();
        for q in oxttl::NQuadsParser::new().for_slice(data[0].credential.document.as_bytes()) {
            let q = q.unwrap();
            rdf += &format!("{} {} {} _:g0 .\n", q.subject, q.predicate, q.object);
        }
        let graph = sparq_core::Graph::load_dataset(&rdf, "nquads").unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&sparq_engine::query_json(&graph, text).unwrap()).unwrap();
        json["results"]["bindings"].as_array().unwrap().clone()
    };
    let unfiltered = "SELECT ?s WHERE { GRAPH ?g { ?s <urn:p> ?v } }";
    let passing = graphs::evaluate_for_request(&plan(unfiltered), &data, DIGEST)
        .unwrap()
        .result;
    for (test, engine_error) in [
        (r#"?v IN ("5", <urn:x>)"#, true),
        (r#"?v = "5""#, true),
        ("?v = <urn:x>", false),
    ] {
        let filter = format!("SELECT ?s WHERE {{ GRAPH ?g {{ ?s <urn:p> ?v FILTER({test}) }} }}");
        let negated =
            format!("SELECT ?s WHERE {{ GRAPH ?g {{ ?s <urn:p> ?v FILTER(!({test})) }} }}");
        let bind = format!("SELECT ?b WHERE {{ GRAPH ?g {{ ?s <urn:p> ?v }} BIND({test} AS ?b) }}");
        for (text, uses_membership) in [(&filter, true), (&negated, false), (&bind, false)] {
            let p = plan(text);
            assert_eq!(
                predicates(&p).into_iter().any(membership),
                uses_membership,
                "{text}"
            );
            let trace = graphs::evaluate_for_request(&p, &data, DIGEST).unwrap();
            let ResultValue::Select { rows, .. } = &trace.result else {
                panic!("SELECT result")
            };
            let expected = engine_rows(text);
            assert_eq!(rows.len(), expected.len(), "{text}");
            let false_cell = released_cell(oxrdf::Literal::from(false).into());
            if text == &bind {
                assert_eq!(expected.len(), 1, "{text}");
                if engine_error {
                    assert!(expected[0].get("b").is_none(), "{text}");
                    assert_eq!(rows[0], [Cell::default()], "{text}");
                } else {
                    assert_eq!(expected[0]["b"]["value"], "false", "{text}");
                    assert_eq!(rows[0], [false_cell], "{text}");
                }
            } else if text == &filter || engine_error {
                assert!(expected.is_empty(), "{text}");
            } else {
                assert_eq!(expected.len(), 1, "{text}");
                assert_eq!(expected[0]["s"]["value"], "urn:s", "{text}");
                assert_eq!(trace.result, passing, "{text}");
            }
            let honest =
                witness_closed::prover_toml(&p, &data, &trace, DIGEST, [3; 32], issuer_root());
            let package = codegen::generate_suite_fixture(&p).unwrap();
            let workspace = closed_native::Workspace::new(&package);
            let root = workspace.0.path();
            execute(&gate, root, &package.name, &honest.unwrap(), "membership")
                .unwrap_or_else(|e| panic!("{text}: {e}"));
            let mut forged = trace.clone();
            if rows.is_empty() {
                forged.result = passing.clone();
            } else if let ResultValue::Select { rows, .. } = &mut forged.result {
                if text == &bind {
                    rows[0][0] = if engine_error {
                        false_cell
                    } else {
                        Cell::default()
                    };
                } else {
                    rows.clear();
                }
            }
            assert_ne!(forged.result, trace.result, "{text}");
            assert!(
                execute(
                    &gate,
                    root,
                    &package.name,
                    &render(&p, &data, &forged, true),
                    "membership_forged"
                )
                .is_err(),
                "{text}"
            );
        }
    }
    support::complete(gate);
}
#[test]
fn filter_constant_membership_compares_identity_only_in_filters() {
    let p = prepare("trial-eligibility", true);
    assert!(predicates(&p).into_iter().any(membership));
    // A closed FILTER's top-level AND/OR rejects on error and false alike.
    for text in [
        r#"ASK { GRAPH ?g { ?s <urn:p> ?m FILTER(?m = "x" || ?m = <urn:y>) } }"#,
        r#"ASK { GRAPH ?g { ?s <urn:p> ?m FILTER(?m IN ("x", "y") && ?s = <urn:s>) } }"#,
    ] {
        let p = graphs::lower(text, bounds()).unwrap();
        assert!(predicates(&p).into_iter().any(membership), "{text}");
    }
    // NOT, BIND and released booleans can observe errors on opaque terms.
    // Tagged constants also use the general value comparator.
    for text in [
        r#"ASK { GRAPH ?g { ?s <urn:p> ?m FILTER(!(?m = "x")) } }"#,
        r#"SELECT ?r WHERE { GRAPH ?g { ?s <urn:p> ?m } BIND(?m IN ("x", "y") AS ?r) }"#,
        r#"SELECT (?m = "x" AS ?r) WHERE { GRAPH ?g { ?s <urn:p> ?m } }"#,
        r#"ASK { GRAPH ?g { ?s <urn:p> ?m FILTER(?m = "x"@en) } }"#,
    ] {
        let p = graphs::lower(text, bounds()).unwrap();
        assert!(!predicates(&p).into_iter().any(membership), "{text}");
    }
}
fn captures(p: &Plan) -> usize {
    p.nodes()
        .iter()
        .filter(|n| matches!(n.operator, Operator::Closed(ClosedOperator::Capture { .. })))
        .count()
}
#[test]
fn canonical_table_buckets_refuse_outer_and_body_overflow() {
    use sparq_zk_query::{credential::assemble_issuer_dataset, interp::evaluate_dataset};
    let target = "trial-eligibility";
    let evaluate = |plan: &Plan, case: &str| {
        let (data, policy) = canonical_fixtures(target, case);
        let dataset = assemble_issuer_dataset(&data, &policy.trust_members, DIGEST).unwrap();
        evaluate_dataset(plan, &dataset, &SuiteEncoder)
    };
    let refused = |result: Result<Trace, sparq_zk_query::Error>| matches!(result, Err(sparq_zk_query::Error::Capacity(m)) if m == "per-table operator output");
    // Outer R4, body R32.
    let plan = canonical_plan(target, Size::Request);
    let rows: Vec<_> = plan.nodes().iter().map(|n| n.output.capacity).collect();
    assert!(rows.contains(&4) && rows.contains(&32), "{rows:?}");
    evaluate(&plan, "honest").unwrap();
    evaluate(&plan, "medicines").unwrap();
    assert!(refused(evaluate(&plan, "diagnoses")));
    // A body bucket below the complete body refuses rather than truncating.
    let bounds = plan.bounds();
    let lowered = sparq_zk_query::lower::lower(&query(target), bounds).unwrap();
    let rows = plan_closed::exists_row_bounds(&lowered, 4, 16);
    let narrow = plan_closed::with_row_bounds(lowered, bounds, &rows).unwrap();
    evaluate(&narrow, "honest").unwrap();
    assert!(refused(evaluate(&narrow, "medicines")));
}
#[test]
fn uncorrelated_not_exists_lowers_its_body_once() {
    for target in ["insurance-closed", "trial-eligibility"] {
        let canonical = canonical_case(target, Size::Request).0;
        for p in [prepare(target, true), canonical] {
            assert_eq!(captures(&p), 0, "{target}");
            assert!(predicates(&p).into_iter().any(semi_join), "{target}");
        }
    }
    // A FILTER that reads an outer variable keeps per-row substitution.
    let text = query("insurance-closed").replace(
        r#"FILTER(?d >= "2021-11-13"^^xsd:date)"#,
        "FILTER(?d >= ?from)",
    );
    let p = prepare_query("insurance-closed", &text, false);
    assert!(captures(&p) > 0);
    assert!(!predicates(&p).into_iter().any(semi_join));
}
#[test]
fn target_queries_match_engine_and_complete_interpreter() {
    for target in TARGETS {
        let p = prepare(target, true);
        for (case, expected) in cases(target) {
            let data = fixtures(target, case);
            let trace = graphs::evaluate_for_request(&p, &data, DIGEST)
                .unwrap_or_else(|e| panic!("{target}/{case}: {e}"));
            assert_eq!(
                released_for(target, &trace.result),
                expected,
                "{target}/{case}"
            );
            assert_eq!(engine(target, &data), expected, "engine {target}/{case}");
            let mut reverse = data.clone();
            reverse.reverse();
            assert_eq!(
                graphs::cells(&graphs::canonical_credentials(reverse).unwrap()).unwrap(),
                graphs::cells(&data).unwrap()
            );
        }
    }
}
#[test]
fn public_constants_and_membership_length_do_not_change_shape_or_source() {
    for target in TARGETS {
        let text = query(target);
        let changed = text
            .replace("urn:claim:", "urn:public:")
            .replace("https://w3id.org/jeswr/awp#", "urn:period:")
            .replace(" = 3", " = 4")
            .replace("urn:fictional:", "urn:receiver:")
            .replace("2021-11-13", "2020-10-12")
            .replace("2026-11-13", "2025-10-12")
            .replace(">= 5", ">= 6")
            .replace("<= 3", "<= 2")
            .replace("0.3", "0.4")
            .replace("condition-a", "condition-b")
            .replace("excluded-x", "excluded-a")
            .replace(", \"excluded-y\"", "")
            .replace(
                ",\n                  <urn:receiver:recycled-content:tier-3>",
                "",
            );
        let a = graphs::lower(&text, bounds()).unwrap();
        let b = graphs::lower(&changed, bounds()).unwrap();
        assert_eq!(a.hash(), b.hash(), "{target}");
        let aa = graphs::bind_issuer_registry(a.clone(), &registry()).unwrap();
        let bb = graphs::bind_issuer_registry(b.clone(), &registry()).unwrap();
        assert_eq!(
            codegen::generate_suite_fixture(&aa).unwrap(),
            codegen::generate_suite_fixture(&bb).unwrap(),
            "authenticated {target}"
        );
        assert_eq!(
            codegen::generate_operator_fixture(&a).unwrap(),
            codegen::generate_operator_fixture(&b).unwrap(),
            "{target}"
        );
    }
}
fn write_package(package: &codegen::Package, root: &Path) {
    for (name, source) in &package.files {
        let file = root.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, source).unwrap();
    }
    if root.join("zk").exists() {
        return;
    }
    std::os::unix::fs::symlink(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../zk")
            .canonicalize()
            .unwrap(),
        root.join("zk"),
    )
    .unwrap();
}
fn execute(
    gate: &support::LiveToolchain,
    root: &Path,
    name: &str,
    input: &str,
    tag: &str,
) -> Result<(), String> {
    std::fs::write(root.join(name).join(format!("Prover_{tag}.toml")), input).unwrap();
    let witness = root.join("target").join(format!("{tag}.gz"));
    if witness.exists() {
        std::fs::remove_file(&witness).unwrap();
    }
    let output = support::live_tool(gate, "nargo")
        .args([
            "execute",
            "--inliner-aggressiveness",
            "0",
            "--package",
            name,
            "--prover-name",
            &format!("Prover_{tag}"),
            tag,
        ])
        .current_dir(root)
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
    if output.status.success() && witness.is_file() {
        Ok(())
    } else {
        Err(format!(
            "{}: {}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ))
    }
}
fn render(p: &Plan, data: &[Credential], trace: &Trace, auth: bool) -> String {
    if auth {
        witness_closed::prover_toml(p, data, trace, DIGEST, [3; 32], issuer_root()).unwrap()
    } else {
        witness_closed::operator_prover_toml(
            p,
            &graphs::cells(data).unwrap(),
            &SuiteEncoder,
            trace,
            DIGEST,
            [3; 32],
        )
        .unwrap()
    }
}
fn rights(p: &Predicate, ids: &mut Vec<u32>) {
    match p {
        Predicate::Exists(x) => ids.extend(x),
        Predicate::SemiJoin(x) => ids.push(*x),
        Predicate::Not(x) => rights(x, ids),
        Predicate::And(a, b) | Predicate::Or(a, b) => {
            rights(a, ids);
            rights(b, ids);
        }
        _ => (),
    }
}
fn exercise(gate: &support::LiveToolchain, target: &str, auth: bool) {
    let p = prepare(target, false);
    let package = if auth {
        codegen::generate_suite_fixture(&p)
    } else {
        codegen::generate_operator_fixture(&p)
    }
    .unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let root = std::env::var_os("SPARQ_CLOSED_NATIVE_DIR")
        .map(|root| {
            Path::new(&root).join(format!(
                "{target}-{}",
                if auth { "authenticated" } else { "operators" }
            ))
        })
        .unwrap_or_else(|| scratch.path().to_path_buf());
    std::fs::create_dir_all(&root).unwrap();
    write_package(&package, &root);
    let compiled = support::live_tool(gate, "nargo")
        .args([
            "compile",
            "--inliner-aggressiveness",
            "0",
            "--package",
            &package.name,
        ])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{target} compilation {}: {}{}",
        compiled.status,
        String::from_utf8_lossy(&compiled.stdout),
        String::from_utf8_lossy(&compiled.stderr)
    );
    assert!(root
        .join("target")
        .join(format!("{}.json", package.name))
        .is_file());
    for (case, expected) in cases(target) {
        let data = fixtures(target, case);
        let trace = graphs::evaluate_for_request(&p, &data, DIGEST).unwrap();
        assert_eq!(released_for(target, &trace.result), expected);
        assert_eq!(engine(target, &data), expected);
        eprintln!("executing {target}/{case} (authenticated={auth})");
        execute(
            gate,
            &root,
            &package.name,
            &render(&p, &data, &trace, auth),
            "honest",
        )
        .unwrap_or_else(|e| panic!("{target}/{case}: {e}"));
        {
            let mut altered = trace.clone();
            alter_result(target, &mut altered);
            assert_ne!(altered.result, trace.result, "{target}/{case}");
            assert!(
                execute(
                    gate,
                    &root,
                    &package.name,
                    &render(&p, &data, &altered, auth),
                    "wrong_result"
                )
                .is_err(),
                "{target}/{case}"
            );
            let source = p
                .nodes()
                .iter()
                .enumerate()
                .find(|(i, n)| {
                    matches!(
                        n.operator,
                        Operator::Closed(ClosedOperator::GraphScan { .. })
                    ) && !trace.tables[*i].rows.is_empty()
                })
                .map(|(i, _)| i)
                .or_else(|| trace.tables.iter().position(|t| !t.rows.is_empty()))
                .expect("an empty global group still has a checked producer");
            let mut hidden = trace.clone();
            hidden.tables[source].rows.pop();
            let error = execute(
                gate,
                &root,
                &package.name,
                &render(&p, &data, &hidden, auth),
                "hidden_row",
            )
            .unwrap_err();
            if matches!(
                &p.nodes()[source].operator,
                Operator::Closed(ClosedOperator::Group { keys, .. }) if keys.is_empty()
            ) {
                // On empty input the only row we can hide is the required
                // global group. The partition check rejects its removal.
                assert_eq!(trace.tables[source].rows.len(), 1);
                assert!(error.contains("Assertion failed: global group"), "{error}");
            } else {
                assert!(
                    error.contains("operator length") || error.contains("operator rows"),
                    "{error}"
                );
            }
            let mut ids = vec![];
            for n in p.nodes() {
                if let Operator::Closed(
                    ClosedOperator::BindBoolean { predicate, .. }
                    | ClosedOperator::Filter { predicate, .. },
                ) = &n.operator
                {
                    rights(predicate, &mut ids);
                }
            }
            if let Some(id) = ids
                .into_iter()
                .find(|id| !trace.tables[*id as usize].rows.is_empty())
            {
                let mut hidden = trace.clone();
                hidden.tables[id as usize].rows.pop();
                let error = execute(
                    gate,
                    &root,
                    &package.name,
                    &render(&p, &data, &hidden, auth),
                    "hidden_matching_right",
                )
                .unwrap_err();
                assert!(
                    error.contains("operator length") || error.contains("operator rows"),
                    "{error}"
                );
            }
        }
    }
}
#[test]
fn insurance_count_operator() {
    let Some(gate) = support::gate("insurance_count_operator", &["nargo"]) else {
        return;
    };
    exercise(&gate, "insurance-count", false);
    support::complete(gate);
}
#[test]
fn insurance_closed_operator() {
    let Some(gate) = support::gate("insurance_closed_operator", &["nargo"]) else {
        return;
    };
    exercise(&gate, "insurance-closed", false);
    support::complete(gate);
}
#[test]
fn trial_eligibility_operator() {
    let Some(gate) = support::gate("trial_eligibility_operator", &["nargo"]) else {
        return;
    };
    exercise(&gate, "trial-eligibility", false);
    support::complete(gate);
}
#[test]
fn recycled_min_operator() {
    let Some(gate) = support::gate("recycled_min_operator", &["nargo"]) else {
        return;
    };
    exercise(&gate, "recycled-min", false);
    support::complete(gate);
}
#[test]
fn insurance_count_authenticated() {
    let Some(gate) = support::gate("insurance_count_authenticated", &["nargo"]) else {
        return;
    };
    exercise(&gate, "insurance-count", true);
    support::complete(gate);
}
#[test]
fn insurance_closed_authenticated() {
    let Some(gate) = support::gate("insurance_closed_authenticated", &["nargo"]) else {
        return;
    };
    exercise(&gate, "insurance-closed", true);
    support::complete(gate);
}
#[test]
fn trial_eligibility_authenticated() {
    let Some(gate) = support::gate("trial_eligibility_authenticated", &["nargo"]) else {
        return;
    };
    exercise(&gate, "trial-eligibility", true);
    support::complete(gate);
}
#[test]
fn recycled_min_authenticated() {
    let Some(gate) = support::gate("recycled_min_authenticated", &["nargo"]) else {
        return;
    };
    exercise(&gate, "recycled-min", true);
    support::complete(gate);
}
#[test]
fn recycled_sum_operator() {
    let Some(gate) = support::gate("recycled_sum_operator", &["nargo"]) else {
        return;
    };
    exercise(&gate, "recycled-sum", false);
    support::complete(gate);
}
#[test]
fn recycled_having_operator() {
    let Some(gate) = support::gate("recycled_having_operator", &["nargo"]) else {
        return;
    };
    exercise(&gate, "recycled-having", false);
    support::complete(gate);
}
#[test]
fn recycled_sum_authenticated() {
    let Some(gate) = support::gate("recycled_sum_authenticated", &["nargo"]) else {
        return;
    };
    exercise(&gate, "recycled-sum", true);
    support::complete(gate);
}
#[test]
fn recycled_having_authenticated() {
    let Some(gate) = support::gate("recycled_having_authenticated", &["nargo"]) else {
        return;
    };
    exercise(&gate, "recycled-having", true);
    support::complete(gate);
}
#[test]
fn export_canonical_solid_programs_when_requested() {
    let Ok(root) = std::env::var("SPARQ_CANONICAL_EXPORT_DIR") else {
        return;
    };
    for target in TARGETS {
        let size = if std::env::var_os("SPARQ_CANONICAL_EXPORT_REQUEST").is_some() {
            Size::Request
        } else {
            Size::Full
        };
        let (plan, data, policy, trace) = canonical_case(target, size);
        let pkg = codegen::generate(&plan).unwrap();
        let root = Path::new(&root).join(target);
        std::fs::create_dir_all(&root).unwrap();
        write_package(&pkg, &root);
        std::fs::write(root.join("package-name"), &pkg.name).unwrap();
        let dir = root.join(&pkg.name);
        std::fs::write(
            dir.join("Prover.toml"),
            canonical_toml(&plan, &data, &policy, &trace),
        )
        .unwrap();
        let mut wrong = trace.clone();
        alter_result(target, &mut wrong);
        std::fs::write(
            dir.join("Prover_wrong.toml"),
            canonical_toml(&plan, &data, &policy, &wrong),
        )
        .unwrap();
    }
}
#[test]
fn export_solid_path_programs_when_requested() {
    if let Ok(root) = std::env::var("SPARQ_CLOSED_EXPORT_DIR") {
        for target in TARGETS {
            for auth in [false, true] {
                let p = prepare(
                    target,
                    std::env::var_os("SPARQ_CLOSED_EXPORT_SMALL").is_none(),
                );
                let data = fixtures(target, "honest");
                let trace = graphs::evaluate_for_request(&p, &data, DIGEST).unwrap();
                let pkg = if auth {
                    codegen::generate_suite_fixture(&p)
                } else {
                    codegen::generate_operator_fixture(&p)
                }
                .unwrap();
                let root = Path::new(&root).join(format!(
                    "{target}-{}",
                    if auth { "authenticated" } else { "operators" }
                ));
                std::fs::create_dir_all(&root).unwrap();
                write_package(&pkg, &root);
                std::fs::write(root.join("package-name"), &pkg.name).unwrap();
                std::fs::write(root.join("row-buckets.json"),serde_json::to_vec_pretty(&p.nodes().iter()
                    .enumerate().map(|(i,n)| serde_json::json!({"node":i,"rows":n.output.capacity,
                        "variables":n.output.variables.iter().map(|v| &p.variable_names()[*v as usize]).collect::<Vec<_>>()})).collect::<Vec<_>>()).unwrap()).unwrap();
                std::fs::write(
                    root.join(&pkg.name).join("Prover.toml"),
                    render(&p, &data, &trace, auth),
                )
                .unwrap();
                let honest = render(&p, &data, &trace, auth);
                let line = honest
                    .lines()
                    .find(|line| line.starts_with("counts = "))
                    .unwrap();
                let mut counts = data.iter().map(|c| c.credential.count).collect::<Vec<_>>();
                counts.resize(4, 0);
                counts[0] = 65;
                let over = honest.replace(line, &format!("counts = {counts:?}"));
                std::fs::write(root.join(&pkg.name).join("Prover_over_capacity.toml"), over)
                    .unwrap();
                let mut wrong = trace.clone();
                alter_result(target, &mut wrong);
                std::fs::write(
                    root.join(&pkg.name).join("Prover_wrong.toml"),
                    render(&p, &data, &wrong, auth),
                )
                .unwrap();
            }
        }
    }
}
#[test]
fn target_capacity_and_reserved_issuer_controls() {
    for target in TARGETS {
        let p = prepare(target, true);
        assert_eq!(p.capacity().credentials, 4);
        assert_eq!(p.credential_quad_capacities(), vec![64; 4]);
        assert_eq!(p.capacity().rows_per_table, 4);
        assert_eq!(p.bounds().rows_per_table, 32);
        assert!(p
            .nodes()
            .iter()
            .all(|n| matches!(n.output.capacity, 4 | 32)));
        assert!(p
            .nodes()
            .iter()
            .filter(|n| n.output.capacity == 32)
            .all(|n| n
                .output
                .variables
                .iter()
                .any(|v| matches!(p.variable_names()[*v as usize].as_str(), "c" | "d" | "m"))));
    }
    let mut reversed = fixtures("recycled-sum", "honest");
    reversed.reverse();
    assert!(
        graphs::evaluate_for_request(&prepare("recycled-sum", true), &reversed, DIGEST)
            .unwrap_err()
            .to_string()
            .contains("canonical credential order")
    );
    let original = query("trial-eligibility");
    let members = (0..16)
        .map(|i| format!("\"excluded-{i}\""))
        .collect::<Vec<_>>()
        .join(",");
    let text = original.replace("\"excluded-x\", \"excluded-y\"", &members);
    let list_plan = prepare_query("trial-eligibility", &text, true);
    assert_eq!(list_plan.hash(), prepare("trial-eligibility", true).hash());
    let medicines = fixtures("trial-eligibility", "medicines");
    assert_eq!(
        released(
            &graphs::evaluate_for_request(&list_plan, &medicines, DIGEST)
                .unwrap()
                .result
        ),
        Some(true)
    );
    let p = prepare("trial-eligibility", true);
    let data = fixtures("trial-eligibility", "medicines");
    assert_eq!(
        released(
            &graphs::evaluate_for_request(&p, &data, DIGEST)
                .unwrap()
                .result
        ),
        Some(true)
    );
    let too_many = vec![medicines[0].clone(); 5];
    assert_eq!(
        graphs::evaluate_for_request(&p, &too_many[..2], DIGEST).unwrap_err(),
        sparq_zk_query::Error::DuplicateCredential
    );
    assert!(matches!(
        graphs::evaluate_for_request(&p, &too_many, DIGEST),
        Err(sparq_zk_query::Error::Capacity(_))
    ));
    let mut source = String::new();
    for i in 0..64 {
        source += &fact("urn:subject", &format!("urn:extra:{i}"), &lit(i, "integer"));
    }
    let too_wide = vec![sign(source, 2, 12)];
    assert!(matches!(
        graphs::evaluate_for_request(&p, &too_wide, DIGEST),
        Err(sparq_zk_query::Error::Capacity(_))
    ));
    let injected = vec![sign(
        fact("urn:s", graphs::VERIFIED_ISSUER, "<urn:evil>"),
        2,
        10,
    )];
    assert!(graphs::cells(&injected)
        .unwrap_err()
        .to_string()
        .contains("verifiedIssuer"));
}

// The recycled queries aggregate a private column. Even an operand
// discarded by MIN has to open against its original input row.
fn aggregate_read(plan: &Plan) -> (String, usize, usize) {
    use sparq_zk_query::interp_closed_group::AggregateKind::{Min, Sum};
    plan.nodes()
        .iter()
        .enumerate()
        .find_map(|(i, n)| {
            let Operator::Closed(ClosedOperator::Group {
                input, aggregates, ..
            }) = &n.operator
            else {
                return None;
            };
            let a = aggregates.iter().find(|a| matches!(a.kind, Min | Sum))?;
            assert!(a.lexical);
            let col = plan.nodes()[*input as usize]
                .output
                .variables
                .iter()
                .position(|v| Some(*v) == a.operand)?;
            Some((format!("lexical_{i}_{col}"), *input as usize, col))
        })
        .expect("a lexical aggregate input")
}

fn assert_target_reads(target: &str, plan: &Plan, names: &std::collections::BTreeSet<&str>) {
    if target.starts_with("recycled-") {
        let (operand, _, _) = aggregate_read(plan);
        assert!(
            names.contains(operand.as_str()),
            "{target} missing {operand}"
        );
    }
    // HAVING consumes its group in a core FILTER. The other targets
    // consume values in a closed predicate or BIND.
    if target == "recycled-having" {
        let filter = plan
            .nodes()
            .iter()
            .position(|node| {
                matches!(node.operator, Operator::Filter(input, _)
                if matches!(plan.nodes()[input as usize].operator,
                    Operator::Closed(ClosedOperator::Group { .. })))
            })
            .expect("HAVING filter");
        assert!(names.contains(format!("reads_{filter}").as_str()));
    } else {
        assert!(
            names.iter().any(|name| name.starts_with("closed_reads_")),
            "{target}"
        );
    }
}

fn required_value_read(
    target: &str,
    p: &Plan,
    trace: &Trace,
) -> (String, sparq_zk_query::interp::Cell) {
    if target == "insurance-closed" {
        let d = p.variable_names().iter().position(|v| v == "d").unwrap() as u32;
        p.nodes()
            .iter()
            .enumerate()
            .find_map(|(i, n)| {
                let Operator::Closed(ClosedOperator::Filter { input, .. }) = &n.operator else {
                    return None;
                };
                let col = p.nodes()[*input as usize]
                    .output
                    .variables
                    .iter()
                    .position(|v| *v == d)?;
                let row = trace.tables[*input as usize].rows.first()?;
                // This real claim is rejected by the date FILTER in NOT EXISTS.
                assert!(trace.tables[i].rows.is_empty());
                Some((format!("closed_reads_{i}_{input}"), row[col]))
            })
            .expect("a non-output claim date read")
    } else {
        assert_eq!(target, "recycled-min");
        let (field, input, col) = aggregate_read(p);
        let rows = &trace.tables[input].rows;
        let smallest = rows.iter().map(|r| r[col].key).min().unwrap();
        let largest = rows.iter().map(|r| r[col]).max_by_key(|c| c.key).unwrap();
        assert!(largest.key > smallest);
        (field, largest)
    }
}

#[test]
fn required_closed_value_reads_fail_at_actual_query_sites() {
    let Some(gate) = support::gate("closed target rejected-row value reads", &["nargo"]) else {
        return;
    };
    for (target, case) in [
        ("insurance-closed", "old-claim"),
        ("recycled-min", "honest"),
    ] {
        let p = prepare(target, false);
        let data = fixtures(target, case);
        let trace = graphs::evaluate_for_request(&p, &data, DIGEST).unwrap();
        let package = codegen::generate_suite_fixture(&p).unwrap();
        let workspace = tempfile::tempdir().unwrap();
        write_package(&package, workspace.path());
        let honest = render(&p, &data, &trace, true);
        execute(
            &gate,
            workspace.path(),
            &package.name,
            &honest,
            "reads_honest",
        )
        .unwrap_or_else(|e| panic!("{target}: {e}"));
        let (field, cell) = required_value_read(target, &p, &trace);
        let lexical = field.starts_with("lexical_");
        let key_marker = |bytes: &[u8]| {
            if lexical {
                format!("key = {bytes:?}")
            } else {
                format!("key={}", serde_json::to_string(bytes).unwrap())
            }
        };
        let key = cell.key[1..].to_vec();
        let marker = key_marker(&key);
        let mut forged = key;
        let payload = if target == "insurance-closed" { 8 } else { 30 };
        forged[payload] ^= 1;
        let changed_marker = key_marker(&forged);
        let prefix = format!("{field} = ");
        let line = honest
            .lines()
            .find(|line| line.starts_with(&prefix))
            .unwrap();
        assert_eq!(line.matches(&marker).count(), 1);
        let changed_line = line.replacen(&marker, &changed_marker, 1);
        let changed = honest.replacen(line, &changed_line, 1);
        let error = execute(
            &gate,
            workspace.path(),
            &package.name,
            &changed,
            "forged_rejected_value_key",
        )
        .unwrap_err();
        let expected = if lexical {
            "lexical opening differs from input cell"
        } else {
            "key disagrees with lexical form"
        };
        assert!(error.contains(expected), "{target}: {error}");
    }
    support::complete(gate);
}

/// The six targets re-issued under an opt-in post-quantum member, with
/// hash-preimage holder binding on every credential.
mod post_quantum {
    use super::*;
    use sparq_merkle_suite::{hbs as member_hbs, mldsa as member_mldsa, Fr};
    use sparq_zk_query::{
        credential_pq::{self, PqCredential, PqTrustMember},
        envelope_policy::{HolderBinding, PolicyInput},
        plan::{EnvelopeFeatures, IssuerSuite},
        witness::{prover_toml_pq, HashHolderWitness, PqInput},
    };
    const HOLDER_SECRET: u64 = 0x5eed_4a11;
    /// One verification method per issuer.
    fn method(issuer: usize) -> oxrdf::NamedNode {
        oxrdf::NamedNode::new(format!("urn:method:{issuer}")).unwrap()
    }
    /// Holder-key node quads per credential.
    pub const HOLDER_QUADS: u32 = 3;

    pub enum Keys {
        HashBased(Vec<sparq_zk::hbs::SecretKey>),
        MlDsa(Vec<member_mldsa::SigningKey>),
    }
    impl Keys {
        pub fn new(suite: IssuerSuite) -> Self {
            match suite {
                IssuerSuite::HashBased => Self::HashBased(
                    (0..ISSUERS.len())
                        .map(|i| {
                            sparq_zk::hbs::SecretKey::generate(
                                sparq_zk::hbs::Params::SUITE,
                                Fr::from(0x1b5_0000 + i as u64),
                                0x10 + i as u128,
                                3,
                                |_, _, _| Ok(()),
                            )
                            .unwrap()
                        })
                        .collect(),
                ),
                _ => Self::MlDsa(
                    (0..ISSUERS.len())
                        .map(|i| member_mldsa::signing_key([40 + i as u8; 32]))
                        .collect(),
                ),
            }
        }
        pub fn members(&self) -> Vec<PqTrustMember> {
            (0..ISSUERS.len())
                .map(|i| PqTrustMember {
                    issuer: oxrdf::NamedNode::new_unchecked(ISSUERS[i]),
                    verification_method: method(i),
                    key_word: match self {
                        Self::HashBased(k) => member_hbs::key_word(&k[i].public_key()),
                        Self::MlDsa(k) => member_mldsa::key_word(&member_mldsa::public_key(&k[i])),
                    },
                })
                .collect()
        }
        fn issue(&mut self, document: &str, issuer: usize, salt: Fr) -> PqCredential {
            match self {
                Self::HashBased(keys) => {
                    let config = format!("_:proof <https://w3id.org/security#cryptosuite> \"{}\" .\n_:proof <https://w3id.org/security#verificationMethod> {} .\n", member_hbs::LMS_POSEIDON2_MERKLE_2026, method(issuer));
                    let key = &mut keys[issuer];
                    let public = key.public_key();
                    PqCredential::hash_based(
                        member_hbs::issue(document, &config, key, salt).unwrap(),
                        public,
                    )
                }
                Self::MlDsa(keys) => {
                    let config = format!("_:proof <https://w3id.org/security#cryptosuite> \"{}\" .\n_:proof <https://w3id.org/security#verificationMethod> {} .\n", member_mldsa::MLDSA44_POSEIDON2_MERKLE_2026, method(issuer));
                    PqCredential::ml_dsa(
                        member_mldsa::issue(document, &config, &keys[issuer], salt).unwrap(),
                        member_mldsa::public_key(&keys[issuer]),
                    )
                }
            }
        }
    }

    /// Re-issue the honest fixture documents with the holder's key node.
    pub fn credentials(target: &str, keys: &mut Keys) -> Vec<PqCredential> {
        let key = credential_pq::holder_key(Fr::from(HOLDER_SECRET)).unwrap();
        let holder = credential_pq::holder_key_quads("urn:subject", "urn:holder-key", key);
        let mut out: Vec<(Word, PqCredential)> = fixtures(target, "honest")
            .iter()
            .enumerate()
            .map(|(n, c)| {
                let document = format!("{}{holder}", c.credential.document);
                let issuer = ISSUERS
                    .iter()
                    .position(|i| {
                        document.contains(&format!(
                            "<{}> <{}> <{i}>",
                            "urn:credential",
                            graphs::ISSUER
                        ))
                    })
                    .expect("fixture issuer");
                let c = keys.issue(&document, issuer, Fr::from(700 + n as u64));
                (
                    sparq_merkle_suite::poseidon::field_bytes(c.signed_message().unwrap()),
                    c,
                )
            })
            .collect();
        out.sort_unstable_by_key(|(m, _)| *m);
        out.into_iter().map(|(_, c)| c).collect()
    }
    type Word = [u8; 32];

    pub fn policy() -> PolicyInput {
        PolicyInput {
            holder_binding: Some(HolderBinding { issuers: None }),
            ..Default::default()
        }
    }

    pub fn plan(target: &str, suite: IssuerSuite, holder: bool) -> Plan {
        let base = canonical_plan(target, Size::Small);
        let b = base.bounds();
        let bounds = Bounds {
            quads_per_credential: b.quads_per_credential + HOLDER_QUADS,
            ..b
        };
        let plan = sparq_zk_query::lower::lower(&query(target), bounds).unwrap();
        plan.with_issuer_suite(suite)
            .with_envelope_features(EnvelopeFeatures {
                holder,
                ..Default::default()
            })
    }

    pub struct Case {
        pub plan: Plan,
        pub data: Vec<PqCredential>,
        pub members: Vec<PqTrustMember>,
        pub trace: Trace,
    }
    pub fn case(target: &str, suite: IssuerSuite) -> Case {
        let mut keys = Keys::new(suite);
        let data = credentials(target, &mut keys);
        let members = keys.members();
        let plan = plan(target, suite, true);
        let dataset = credential_pq::assemble_dataset(&data, &members, DIGEST).unwrap();
        let trace =
            sparq_zk_query::interp::evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
        assert_eq!(released_for(target, &trace.result), Some(true), "{target}");
        Case {
            plan,
            data,
            members,
            trace,
        }
    }
    pub fn render(case: &Case, trace: &Trace) -> Result<String, sparq_zk_query::Error> {
        prover_toml_pq(
            &case.plan,
            &case.data,
            trace,
            DIGEST,
            [3; 32],
            PqInput {
                policy: &policy(),
                members: &case.members,
                holders: &[HashHolderWitness {
                    secret: Fr::from(HOLDER_SECRET),
                }],
                holder_slots: &vec![0; case.data.len()],
            },
        )
    }

    #[test]
    fn wide_openings_cover_active_and_padded_slots_in_both_suites() {
        use sparq_zk_query::capacity::OpeningProfile;
        let profile = OpeningProfile::Wide;
        let limits = profile.limits();
        for suite in [IssuerSuite::HashBased, IssuerSuite::MlDsa44] {
            let mut fixture = case("recycled-min", suite);
            fixture.plan = fixture.plan.with_opening_profile(profile);
            let raw = witness::parse(&render(&fixture, &fixture.trace).unwrap());
            let mut seen = [false; 2];
            for (i, n) in fixture
                .plan
                .credential_quad_capacities()
                .into_iter()
                .enumerate()
            {
                let quads = raw[&format!("credential_{i}")].as_array().unwrap();
                assert_eq!(quads.len(), n as usize);
                let count = fixture.data.get(i).map_or(0, |c| c.count as usize);
                for (j, q) in quads.iter().enumerate() {
                    let object = &q["object"];
                    let active = j < count;
                    seen[usize::from(active)] = true;
                    assert_eq!(object["kind"] != 0, active);
                    for (field, size) in [
                        ("lexical", limits.object),
                        ("datatype", limits.datatype),
                        ("language", limits.language),
                    ] {
                        let bytes = object[field].as_array().unwrap();
                        assert_eq!(bytes.len(), size as usize, "{suite:?} {field}");
                        let len = object[format!("{field}_len")].as_u64().unwrap() as usize;
                        assert!(bytes[len..].iter().all(|b| *b == 0));
                    }
                }
            }
            assert_eq!(seen, [true, true]);
        }
    }

    pub fn run(gate: &support::LiveToolchain, suite: IssuerSuite) {
        let export = std::env::var_os("SPARQ_PQ_EXPORT").map(std::path::PathBuf::from);
        for target in TARGETS {
            let case = case(target, suite);
            let input = render(&case, &case.trace).unwrap();
            let package = codegen::generate(&case.plan).unwrap();
            let workspace = closed_native::Workspace::new(&package);
            execute(gate, workspace.0.path(), &package.name, &input, "pq_target")
                .unwrap_or_else(|e| panic!("{target}: {e}"));
            let mut altered = case.trace.clone();
            alter_result(target, &mut altered);
            assert!(
                execute(
                    gate,
                    workspace.0.path(),
                    &package.name,
                    &render(&case, &altered).unwrap(),
                    "pq_wrong_result"
                )
                .is_err(),
                "{target}"
            );
            // A wrong holder preimage has no witness.
            let wrong = input.replacen(
                &format!(
                    "secret = \"{}\"",
                    sparq_zk::field::field_to_hex(&Fr::from(HOLDER_SECRET))
                ),
                "secret = \"0x02\"",
                1,
            );
            assert_ne!(wrong, input, "{target}");
            assert!(
                execute(
                    gate,
                    workspace.0.path(),
                    &package.name,
                    &wrong,
                    "pq_wrong_holder"
                )
                .is_err(),
                "{target}"
            );
            if let Some(root) = &export {
                let dir = root.join(suite.name()).join(target);
                write_package(&package, &dir);
                std::fs::write(dir.join(&package.name).join("Prover.toml"), &input).unwrap();
                if suite == IssuerSuite::MlDsa44 {
                    let signatures = credential_pq::released_signatures(&case.data).unwrap();
                    let bytes: usize = signatures.iter().map(|s| s.signature.len()).sum();
                    std::fs::write(dir.join("released_signature_bytes"), bytes.to_string())
                        .unwrap();
                }
            }
            eprintln!("{} target {target}: execution accepted; altered result and wrong holder secret refused", suite.name());
        }
    }
    fn single(suite: IssuerSuite) -> Case {
        let mut keys = match suite {
            IssuerSuite::HashBased => Keys::HashBased(vec![sparq_zk::hbs::SecretKey::generate(
                sparq_zk::hbs::Params::SUITE,
                Fr::from(41u64),
                42,
                0,
                |_, _, _| Ok(()),
            )
            .unwrap()]),
            IssuerSuite::MlDsa44 => Keys::MlDsa(vec![member_mldsa::signing_key([43; 32])]),
            IssuerSuite::Schnorr => unreachable!(),
        };
        let holder = credential_pq::holder_key(Fr::from(HOLDER_SECRET)).unwrap();
        let document = format!(
            "<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n<urn:vc> <https://www.w3.org/2018/credentials#issuer> <{}> .\n<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject> <urn:subject> .\n{}",
            ISSUERS[0], credential_pq::holder_key_quads("urn:subject", "urn:key", holder)
        );
        let data = vec![keys.issue(&document, 0, Fr::from(44u64))];
        let member = data[0].trust_member().unwrap();
        let mut other = member.clone();
        other.issuer = oxrdf::NamedNode::new_unchecked(ISSUERS[1]);
        other.verification_method = method(1);
        let members = vec![member, other];
        let plan = sparq_zk_query::lower::lower(
            "ASK {}",
            Bounds {
                credentials: 1,
                quads_per_credential: 8,
                rows_per_table: 2,
            },
        )
        .unwrap()
        .with_issuer_suite(suite)
        .with_envelope_features(EnvelopeFeatures {
            holder: true,
            ..Default::default()
        });
        let dataset = credential_pq::assemble_dataset(&data, &members, DIGEST).unwrap();
        let trace =
            sparq_zk_query::interp::evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
        Case {
            plan,
            data,
            members,
            trace,
        }
    }

    #[test]
    fn renderer_refuses_unusable_holder_evidence() {
        let case = single(IssuerSuite::MlDsa44);
        let render = |holders: &[HashHolderWitness], slots: &[u32], policy: &PolicyInput| {
            prover_toml_pq(
                &case.plan,
                &case.data,
                &case.trace,
                DIGEST,
                [3; 32],
                PqInput {
                    policy,
                    members: &case.members,
                    holders,
                    holder_slots: slots,
                },
            )
        };
        let holder = [HashHolderWitness {
            secret: Fr::from(HOLDER_SECRET),
        }];
        let wrong = [HashHolderWitness {
            secret: Fr::from(HOLDER_SECRET + 1),
        }];
        let all = policy();
        render(&holder, &[0], &all).unwrap();
        assert!(render(&[], &[0], &all).is_err());
        assert!(render(&holder, &[1], &all).is_err());
        assert!(render(&holder, &[0, 0], &all).is_err());
        assert!(render(&wrong, &[0], &all).is_err());
        let scoped = PolicyInput {
            holder_binding: Some(HolderBinding {
                issuers: Some(vec![case.members[1].issuer.clone()]),
            }),
            ..Default::default()
        };
        render(&[], &[], &scoped).unwrap();
        assert!(render(&[], &[1], &scoped).is_err());
        assert!(render(&holder, &[0], &scoped).is_err());
    }

    pub fn check_guard(
        gate: &support::LiveToolchain,
        suite: IssuerSuite,
        assertion: &str,
        change: impl FnOnce(&Case, &str) -> String,
    ) {
        let case = single(suite);
        let input = render(&case, &case.trace).unwrap();
        let package = codegen::generate(&case.plan).unwrap();
        let workspace = closed_native::Workspace::new(&package);
        let run = |toml, tag| execute(gate, workspace.0.path(), &package.name, toml, tag);
        run(&input, "honest").unwrap();
        let bad = change(&case, &input);
        assert_ne!(bad, input);
        let err = run(&bad, "altered").expect_err(assertion);
        assert!(
            err.contains(&format!("Assertion failed: {assertion}")),
            "{err}"
        );
    }

    pub fn change_release(case: &Case, input: &str, block: &str) -> String {
        use sparq_zk_query::statement::{binding, hex, Layout, Statement};
        let plan = &case.plan;
        let envelope =
            sparq_zk_query::witness::pq_envelope_inputs(&policy(), &case.members).unwrap();
        let signatures = credential_pq::released_signatures(&case.data).unwrap();
        let revealed = credential_pq::verify_released(&signatures, &case.members).unwrap();
        let statement = Statement {
            request_digest: DIGEST,
            input_commitment: plan
                .commitment_hash()
                .commit(&[signatures[0].message], [3; 32])
                .unwrap(),
            signature_mode: 0,
            result: case.trace.witness_result(plan).unwrap(),
            result_digest: [0; 32],
        };
        let mut words = Layout::new(plan)
            .reconstruct_revealed(plan, &statement, &envelope, &revealed)
            .unwrap();
        // In a one-slot statement the final words are the message, key, method
        // and issuer, then the binding. Rebind the altered public input so only
        // the opening check can reject it.
        let blocks = ["messages", "keys", "methods", "issuers"];
        let old_binding = words.pop().unwrap();
        let i = words.len() - blocks.len() + blocks.iter().position(|b| *b == block).unwrap();
        let old = words[i];
        words[i][31] ^= 1;
        let line = input
            .lines()
            .find(|line| line.starts_with(&format!("revealed_{block} = ")))
            .unwrap();
        assert_eq!(line.matches(&hex(old)).count(), 1);
        input
            .replace(line, &line.replace(&hex(old), &hex(words[i])))
            .replace(&hex(old_binding), &hex(binding(&words).unwrap()))
    }

    pub fn change_holder(_: &Case, input: &str) -> String {
        use sparq_zk::field::field_to_hex;
        // Keep the preimage check valid. Only the signed literal still names the old key.
        let old = Fr::from(HOLDER_SECRET);
        let new = Fr::from(HOLDER_SECRET + 1);
        let key = |s| field_to_hex(&credential_pq::holder_key(s).unwrap());
        assert_eq!(input.matches(&key(old)).count(), 1);
        assert_eq!(input.matches(&field_to_hex(&old)).count(), 1);
        input
            .replace(&key(old), &key(new))
            .replace(&field_to_hex(&old), &field_to_hex(&new))
    }

    #[test]
    fn member_plans_change_only_their_own_hash() {
        let target = TARGETS[0];
        let default = canonical_plan(target, Size::Small);
        // The insurance-count shape at 2/8/2 is unchanged from 18700d3bb.
        // The third numeric read checks ?v2 = 0 alongside the two range tests.
        // The insurance-count program with bounds 2/8/2.
        use sha2::{Digest, Sha256};
        assert_eq!(
            blake3::Hash::from(default.hash()).to_hex().as_str(),
            "afd53879adca40870f630553e4c137954661d450c36171c4f5ccd1d9c4b87665"
        );
        let package = codegen::generate(&default).unwrap();
        let source = &package.files[&format!("{}/src/main.nr", package.name)];
        assert!(source.contains("ops_closed_expr::evaluate_opened("));
        assert_eq!(
            format!("{:x}", Sha256::digest(source)),
            "57aacadbc3b5114ac741ef1711a5b838bde4a4483e25ee83ca649ba8bdf6257c"
        );
        assert_eq!(
            default.hash(),
            default
                .clone()
                .with_issuer_suite(IssuerSuite::Schnorr)
                .hash()
        );
        let a = default.clone().with_issuer_suite(IssuerSuite::HashBased);
        let b = default.clone().with_issuer_suite(IssuerSuite::MlDsa44);
        assert_ne!(a.hash(), default.hash());
        assert_ne!(b.hash(), default.hash());
        assert_ne!(a.hash(), b.hash());
        assert_eq!(
            codegen::generate(&default).unwrap().files,
            codegen::generate(&default.clone().with_issuer_suite(IssuerSuite::Schnorr))
                .unwrap()
                .files
        );
    }
    /// The default member at the same bounds, without holder binding: the
    /// comparison program. Exported beside the members under `SPARQ_PQ_EXPORT`.
    #[test]
    fn default_member_renders_at_member_bounds() {
        let export = std::env::var_os("SPARQ_PQ_EXPORT").map(std::path::PathBuf::from);
        let targets = if export.is_some() {
            &TARGETS[..]
        } else {
            &TARGETS[..1]
        };
        for &target in targets {
            let (data, policy) = canonical_fixtures(target, "honest");
            let plan = plan(target, IssuerSuite::Schnorr, false);
            let dataset = sparq_zk_query::credential::assemble_issuer_dataset(
                &data,
                &policy.trust_members,
                DIGEST,
            )
            .unwrap();
            let trace =
                sparq_zk_query::interp::evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
            assert_eq!(released_for(target, &trace.result), Some(true), "{target}");
            let input = canonical_toml(&plan, &data, &policy, &trace);
            let package = codegen::generate(&plan).unwrap();
            if let Some(root) = &export {
                let dir = root.join(IssuerSuite::Schnorr.name()).join(target);
                write_package(&package, &dir);
                std::fs::write(dir.join(&package.name).join("Prover.toml"), &input).unwrap();
            }
        }
    }
    #[test]
    fn released_signatures_are_checked_natively() {
        let case = case(TARGETS[0], IssuerSuite::MlDsa44);
        let mut signatures = credential_pq::released_signatures(&case.data).unwrap();
        credential_pq::verify_released(&signatures, &case.members).unwrap();
        let honest = signatures[0].clone();
        signatures[0].message[31] ^= 1;
        assert!(credential_pq::verify_released(&signatures, &case.members).is_err());
        // Each identifier must agree with the policy entry.
        let other = oxrdf::NamedNode::new("urn:other").unwrap();
        for change in [
            |r: &mut credential_pq::ReleasedSignature, o| r.identifiers.verification_method = o,
            |r: &mut credential_pq::ReleasedSignature, o| r.identifiers.issuer = Some(o),
            |r: &mut credential_pq::ReleasedSignature, o| r.identifiers.securing_mechanism = o,
            |r: &mut credential_pq::ReleasedSignature, _| r.identifiers.cryptosuite.clear(),
        ] {
            let mut record = honest.clone();
            change(&mut record, other.clone());
            assert!(credential_pq::verify_released(&[record], &case.members).is_err());
        }
    }
}

#[test]
fn hash_based_member_executes_all_six_solid_targets() {
    let Some(gate) = support::gate(
        "hash_based_member_executes_all_six_solid_targets",
        &["nargo"],
    ) else {
        return;
    };
    post_quantum::run(&gate, sparq_zk_query::plan::IssuerSuite::HashBased);
    support::complete(gate);
}
#[test]
fn ml_dsa_member_executes_all_six_solid_targets() {
    let Some(gate) = support::gate("ml_dsa_member_executes_all_six_solid_targets", &["nargo"])
    else {
        return;
    };
    post_quantum::run(&gate, sparq_zk_query::plan::IssuerSuite::MlDsa44);
    support::complete(gate);
}

#[test]
fn pq_checks_issuer_signature() {
    use sparq_zk::field::field_to_hex;
    use sparq_zk_query::{credential_pq::PqIssuer, plan::IssuerSuite};
    let Some(gate) = support::gate("pq_checks_issuer_signature", &["nargo"]) else {
        return;
    };
    post_quantum::check_guard(
        &gate,
        IssuerSuite::HashBased,
        "hash-based issuer signature",
        |case, input| {
            let PqIssuer::HashBased { signature, .. } = &case.data[0].issuer else {
                unreachable!()
            };
            let c = field_to_hex(&signature.c);
            assert_eq!(input.matches(&c).count(), 1);
            input.replace(&c, "0x01")
        },
    );
    support::complete(gate);
}

#[test]
fn pq_checks_released_message() {
    let Some(gate) = support::gate("pq_checks_released_message", &["nargo"]) else {
        return;
    };
    post_quantum::check_guard(
        &gate,
        sparq_zk_query::plan::IssuerSuite::MlDsa44,
        "revealed credential message",
        |case, input| post_quantum::change_release(case, input, "messages"),
    );
    support::complete(gate);
}

#[test]
fn pq_checks_released_key() {
    let Some(gate) = support::gate("pq_checks_released_key", &["nargo"]) else {
        return;
    };
    post_quantum::check_guard(
        &gate,
        sparq_zk_query::plan::IssuerSuite::MlDsa44,
        "revealed credential key",
        |case, input| post_quantum::change_release(case, input, "keys"),
    );
    support::complete(gate);
}

#[test]
fn pq_checks_released_method() {
    let Some(gate) = support::gate("pq_checks_released_method", &["nargo"]) else {
        return;
    };
    post_quantum::check_guard(
        &gate,
        sparq_zk_query::plan::IssuerSuite::MlDsa44,
        "revealed credential method",
        |case, input| post_quantum::change_release(case, input, "methods"),
    );
    support::complete(gate);
}

#[test]
fn pq_checks_released_issuer() {
    let Some(gate) = support::gate("pq_checks_released_issuer", &["nargo"]) else {
        return;
    };
    post_quantum::check_guard(
        &gate,
        sparq_zk_query::plan::IssuerSuite::MlDsa44,
        "revealed credential issuer",
        |case, input| post_quantum::change_release(case, input, "issuers"),
    );
    support::complete(gate);
}

#[test]
fn pq_checks_signed_holder_literal() {
    let Some(gate) = support::gate("pq_checks_signed_holder_literal", &["nargo"]) else {
        return;
    };
    post_quantum::check_guard(
        &gate,
        sparq_zk_query::plan::IssuerSuite::MlDsa44,
        "holder key opening differs",
        post_quantum::change_holder,
    );
    support::complete(gate);
}

#[test]
fn pq_checks_issuer_membership() {
    let Some(gate) = support::gate("pq_checks_issuer_membership", &["nargo"]) else {
        return;
    };
    post_quantum::check_guard(
        &gate,
        sparq_zk_query::plan::IssuerSuite::MlDsa44,
        "issuer authorization set",
        |_, input| {
            // Flip the direction of the private path within the two-member tree.
            if input.contains("issuer_index = 0") {
                input.replace("issuer_index = 0", "issuer_index = 1")
            } else {
                input.replace("issuer_index = 1", "issuer_index = 0")
            }
        },
    );
    support::complete(gate);
}
