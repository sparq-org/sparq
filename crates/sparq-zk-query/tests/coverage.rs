#[path = "support/authenticated.rs"]
mod authenticated;
#[path = "support/case_part.rs"]
mod case_part;
#[path = "support/corpus_sources.rs"]
mod corpus_sources;
#[path = "support/corpus.rs"]
mod descriptors;
#[path = "support/fixture.rs"]
mod fixture_support;
#[path = "support/representatives.rs"]
mod representatives;
#[path = "../../sparq-zk-compose/tests/support/mod.rs"]
mod support;
use corpus_sources::{corpus, fragments, merged_manifest, root};
use descriptors::{bounds, corpus_plan, B};
use fixture_support::{dataset, FixtureEncoder, Workspace};
use serde_json::Value;
use sparq_zk_compose::driver::ProgramProver;
use sparq_zk_query::{
    capacity::Bounds,
    codegen::Package,
    credential::Credential,
    interp::{evaluate_with_vocabulary, Cell, CredentialCells, ResultValue, Trace},
    lower::lower,
    plan::{GenerationMode, Plan},
    witness::prover_toml,
};

#[test]
fn compiler_manifest_preserves_case_bounds_and_operator_plan_hashes() {
    let corpus = corpus();
    for (id, quads, rows) in [
        ("reject-construct", 16, 16),
        ("reject-nullable-path-lowered-sequence", 16, 4),
        ("seq-private", 4, 4),
        ("concat-private", 3, 2),
    ] {
        let fixture = corpus["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == id)
            .unwrap();
        let b = bounds(fixture).unwrap();
        assert_eq!(b.quads_per_credential, quads);
        assert_eq!(b.rows_per_table, rows);
        let (plan, mode) = corpus_plan(fixture).unwrap();
        assert_eq!(mode, GenerationMode::Operator);
        let package = sparq_zk_query::codegen::generate_operator_fixture(&plan).unwrap();
        assert_eq!(
            package.name,
            format!("query_{}", descriptors::plan_hash(&plan, mode))
        );
    }
}

fn corpus_package(plan: &Plan, mode: GenerationMode) -> Package {
    descriptors::package(plan, mode).unwrap()
}

fn package_optional_cases() -> impl Iterator<Item = (Value, sparq_zk_query::plan::Plan)> {
    let bounds = Bounds {
        rows_per_table: 16,
        ..B
    };
    let corpus = corpus();
    [
        "optional-exists-merged-conjunct",
        "optional-not-exists-unbound",
    ]
    .into_iter()
    .map(move |id| {
        let case = corpus["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap();
        let plan = lower(case["query"].as_str().unwrap(), bounds).unwrap();
        (case.clone(), plan)
    })
}

#[test]
fn optional_exists_matches_the_engine_at_package_compiler_bounds() {
    for (case, plan) in package_optional_cases() {
        host_fixture(&case, &plan);
        sparq_zk_query::codegen::generate_operator_fixture(&plan).unwrap();
    }
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn optional_exists_package_witness_controls() {
    let Some(gate) = support::gate("optional_exists_package_witness_controls", &["nargo", "bb"])
    else {
        return;
    };
    for (case, plan) in package_optional_cases() {
        let (data, trace, _) = host_fixture(&case, &plan);
        let package = sparq_zk_query::codegen::generate_operator_fixture(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let render = |t: &Trace, digest| {
            prover_toml(&plan, &data, &FixtureEncoder, t, [digest; 32], [3; 32]).unwrap()
        };
        let honest = render(&trace, 7);
        driver.execute(&honest, "honest").unwrap();
        fixture_support::assert_filter_controls(&driver, &plan, &trace, render);
    }
    support::complete(gate);
}

#[test]
fn workspaces_for_the_same_plan_can_coexist() {
    let plan = lower("ASK {}", B).unwrap();
    let package = sparq_zk_query::codegen::generate_operator_fixture(&plan).unwrap();
    let first = Workspace::new(&package);
    let second = Workspace::new(&package);
    assert_ne!(first.0, second.0);
    drop(first);
    assert!(second.0.join("Nargo.toml").is_file());
}

#[test]
fn manifest_covers_the_corpus_without_overstating_and_never_lowers_the_floor() {
    let m = merged_manifest();
    let c = corpus();
    let inventory: Value = serde_json::from_str(
        &std::fs::read_to_string(root().join("zk/sparql-evaluator/coverage.json")).unwrap(),
    )
    .unwrap();
    for (group, key) in [("cases", "id"), ("features", "id"), ("functions", "name")] {
        let source = if group == "cases" { &c } else { &inventory };
        let expected: std::collections::BTreeSet<_> = source[group]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r[key].as_str().unwrap())
            .collect();
        let actual: std::collections::BTreeSet<_> = m[group]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r[key].as_str().unwrap())
            .collect();
        assert_eq!(expected, actual, "{group} inventory");
        assert_eq!(
            actual.len(),
            m[group].as_array().unwrap().len(),
            "duplicate {group}"
        );
    }
    assert_eq!(m["evidence"]["negative_cases_are_feature_support"], false);
    let cases = m["cases"].as_array().unwrap();
    for entry in cases {
        let fixture = c["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == entry["id"])
            .unwrap();
        match entry["status"].as_str().unwrap() {
            "passing" => {
                assert_eq!(fixture["expected"]["kind"], "result");
                corpus_plan(fixture).unwrap();
            }
            "refused" => assert_eq!(
                lower(fixture["query"].as_str().unwrap(), bounds(fixture).unwrap())
                    .unwrap_err()
                    .to_string(),
                entry["refusal"].as_str().unwrap()
            ),
            "not_attempted" => (),
            other => panic!("unknown status {other}"),
        }
    }
    for group in ["features", "functions"] {
        for row in m[group].as_array().unwrap() {
            let positives = row["positive_cases"].as_array().unwrap();
            assert!(matches!(
                row["status"].as_str(),
                Some("not_attempted" | "refused" | "partial_fixture_coverage")
            ));
            if row["status"] == "partial_fixture_coverage" {
                assert!(!positives.is_empty());
            } else {
                assert!(positives.is_empty());
            }
            for id in positives {
                if let Some(reference) = id.as_str().and_then(|s| s.strip_prefix("noir:")) {
                    assert_eq!(row["evidence"]["layer"], "isolated_gadget_execution");
                    assert_eq!(row["guest_proof_evidence"], "not_asserted");
                    assert_noir_reference(reference, false);
                    continue;
                }
                if let Some(reference) = id.as_str().and_then(|s| s.strip_prefix("rust:")) {
                    assert_eq!(row["evidence"]["layer"], "isolated_gadget_execution");
                    assert_eq!(row["guest_proof_evidence"], "not_asserted");
                    assert_rust_reference(reference);
                    continue;
                }
                assert!(
                    cases
                        .iter()
                        .any(|c| c["id"] == *id && c["status"] == "passing"),
                    "feature claim lacks executed case: {id}"
                );
            }
            for id in row["rejection_cases"].as_array().into_iter().flatten() {
                if let Some(reference) = id.as_str().and_then(|s| s.strip_prefix("noir:")) {
                    assert_eq!(row["evidence"]["layer"], "isolated_gadget_execution");
                    assert_noir_reference(reference, true);
                }
            }
        }
    }
    for row in m["isolated_extensions"].as_array().into_iter().flatten() {
        assert_isolated_extension(row);
    }
    let floor: Value = serde_json::from_str(
        &std::fs::read_to_string(root().join("zk/noir-query/coverage-floor.json")).unwrap(),
    )
    .unwrap();
    for id in floor["passing_cases"].as_array().unwrap() {
        assert!(
            cases
                .iter()
                .any(|c| c["id"] == *id && c["status"] == "passing"),
            "coverage floor: {id}"
        );
    }
}

#[test]
fn expression_fixtures_retain_circuit_evidence_alongside_isolated_controls() {
    let manifest = merged_manifest();
    for fixture in fragments()["expr.json"]["fixtures"].as_array().unwrap() {
        for (group, key, claims) in [
            ("features", "id", "features"),
            ("functions", "name", "probes"),
        ] {
            let inventory = manifest[group].as_array().unwrap();
            for claim in fixture[claims].as_array().unwrap() {
                let entry = inventory.iter().find(|row| row[key] == *claim);
                // Named probes also include operators and syntax forms.
                if group == "functions" && entry.is_none() {
                    continue;
                }
                let entry = entry.unwrap_or_else(|| panic!("unknown {group} claim {claim}"));
                assert!(
                    entry["positive_cases"]
                        .as_array()
                        .unwrap()
                        .contains(&fixture["id"]),
                    "missing circuit evidence for {claim} in {}",
                    fixture["id"]
                );
            }
        }
    }
}

#[test]
fn isolated_expression_extensions_require_noir_controls() {
    let manifest = merged_manifest();
    for row in manifest["isolated_extensions"].as_array().unwrap() {
        assert_isolated_extension(row);
    }
    let mut host_only = manifest["isolated_extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "literal_dispatch_and_capacity_controls")
        .unwrap()
        .clone();
    host_only["positive_cases"] =
        serde_json::json!(["rust:expr_tests::literal_dispatch_recommendation_table"]);
    assert!(std::panic::catch_unwind(|| assert_isolated_extension(&host_only)).is_err());
}

fn assert_isolated_extension(row: &Value) {
    assert_eq!(row["guest_proof_evidence"], "not_asserted");
    assert!(
        row["positive_cases"]
            .as_array()
            .unwrap()
            .iter()
            .any(|id| id.as_str().is_some_and(|s| s.starts_with("noir:"))),
        "isolated expression coverage needs a native gadget control"
    );
    for (group, rejection) in [("positive_cases", false), ("rejection_cases", true)] {
        for id in row[group].as_array().unwrap() {
            let id = id.as_str().unwrap();
            if let Some(reference) = id.strip_prefix("noir:") {
                assert_noir_reference(reference, rejection);
            } else if let Some(reference) = id.strip_prefix("rust:") {
                assert!(!rejection);
                if matches!(
                    reference,
                    "expr_tests::literal_dispatch_recommendation_table"
                        | "expr_tests::cell_alias_binding_keeps_rdf_identity"
                ) {
                    // These supplemental host controls run in the ordinary Rust legs.
                    // Native gadget controls above remain independently required.
                    let (module, function, _) = rust_test_source(reference);
                    let inventory = std::fs::read_to_string(
                        root().join("crates/sparq-zk-query/tests/live-tests.txt"),
                    )
                    .unwrap();
                    assert!(!inventory
                        .lines()
                        .any(|line| line == format!("live src/lower/{module}.rs::{function}")));
                } else {
                    assert_rust_reference(reference);
                }
            } else {
                panic!("unknown isolated evidence reference: {id}");
            }
        }
    }
}

fn rust_test_source(reference: &str) -> (String, String, String) {
    let (module, function) = reference.split_once("::").expect("Rust test reference");
    for identifier in [module, function] {
        assert!(
            !identifier.is_empty()
                && identifier
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        );
    }
    let source = std::fs::read_to_string(
        root()
            .join("crates/sparq-zk-query/src/lower")
            .join(format!("{module}.rs")),
    )
    .unwrap();
    let (before, _) = source
        .split_once(&format!("fn {function}("))
        .expect("referenced live Rust test");
    assert_eq!(
        before
            .lines()
            .rev()
            .find(|s| !s.trim().is_empty())
            .unwrap()
            .trim(),
        "#[test]"
    );
    (module.to_owned(), function.to_owned(), source)
}

fn assert_rust_reference(reference: &str) {
    let (module, function, source) = rust_test_source(reference);
    let (_, body) = source
        .split_once(&format!("fn {function}("))
        .expect("referenced live Rust test");
    // The gate checker parses Rust functions, including their embedded Noir tests.
    assert!(body.contains("crate::support::gate("));
    assert!(body.contains("crate::support::complete("));
    let inventory =
        std::fs::read_to_string(root().join("crates/sparq-zk-query/tests/live-tests.txt")).unwrap();
    assert!(inventory
        .lines()
        .any(|line| line == format!("live src/lower/{module}.rs::{function}")));
}

// Isolated gadget references are tracked separately from generated-query cases.
// The workflow runs the committed package's tests; these references cannot raise
// the query corpus floor or claim guest-proof coverage.
fn assert_noir_reference(reference: &str, rejection: bool) {
    let (module, function) = reference.split_once("::").expect("Noir test reference");
    assert!(module
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_'));
    assert!(function
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_'));
    let directory = root().join("zk/noir-query/core/src");
    let source = std::fs::read_to_string(directory.join(format!("{module}.nr")))
        .expect("referenced Noir module");
    let declaration = format!("fn {function}(");
    let preceding = source
        .split_once(&declaration)
        .expect("referenced Noir test")
        .0;
    let attribute = preceding
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap()
        .trim();
    if rejection {
        assert!(
            attribute.starts_with("#[test(should_fail"),
            "rejection test: {reference}"
        );
    } else {
        assert_eq!(attribute, "#[test]", "positive test: {reference}");
    }
}

fn assert_expected(trace: &Trace, fixture: &Value) {
    let expected = &fixture["expected"]["result"];
    match &trace.result {
        ResultValue::Construct(_) => unreachable!("graph oracle checks canonical bytes"),
        ResultValue::Ask(value) => assert_eq!(Some(*value), expected["Ask"].as_bool()),
        ResultValue::Select { variables, rows } => {
            let expected = &expected["Select"];
            assert_eq!(
                *variables,
                expected["variables"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            );
            let mut expected_rows = vec![];
            for row in expected["rows"].as_array().unwrap() {
                let mut cells = vec![];
                for term in row.as_array().unwrap() {
                    if term.is_null() {
                        cells.push(None);
                        continue;
                    }
                    let (_, terms) =
                        dataset(&format!("<urn:s> <urn:p> {} .", term.as_str().unwrap()));
                    use sparq_zk_query::interp::EncodeTerm;
                    cells.push(Some(FixtureEncoder.encode(&terms[2]).unwrap().enc));
                }
                expected_rows.push(cells);
            }
            let mut actual: Vec<Vec<_>> = rows
                .iter()
                .map(|r| r.iter().map(|c| c.bound.then_some(c.enc)).collect())
                .collect();
            if expected["order"] == "Bag" {
                actual.sort();
                expected_rows.sort();
            }
            assert_eq!(actual, expected_rows, "{}", fixture["id"]);
        }
    }
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn corpus_cases_execute_with_engine_expected_result_and_altered_witness_controls() {
    let Some(gate) = support::gate(
        "corpus_cases_execute_with_engine_expected_result_and_altered_witness_controls",
        &["nargo", "bb"],
    ) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        !is_property_path_case(fixture) && !is_construct(fixture) && !is_expression_case(fixture)
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn property_path_corpus_executes_with_altered_witness_controls() {
    let Some(gate) = support::gate(
        "property_path_corpus_executes_with_altered_witness_controls",
        &["nargo", "bb"],
    ) else {
        return;
    };
    execute_corpus_cases(is_property_path_case);
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_sequence_controls() {
    let Some(gate) = support::gate("order_lane_sequence_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        matches!(
            fixture["id"].as_str().unwrap(),
            "ordered-limit-offset"
                | "subquery-order-does-not-order-outer-bag"
                | "seq-private"
                | "seq-private-distinct"
                | "seq-tie"
                | "seq-slice"
                | "seq-desc-slice"
                | "seq-abs"
                | "seq-constant-lang"
        )
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_join_controls() {
    let Some(gate) = support::gate("order_lane_join_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        let id = fixture["id"].as_str().unwrap();
        id.starts_with("seq-optional-") || id == "seq-minus"
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_numeric_controls() {
    let Some(gate) = support::gate("order_lane_numeric_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        let id = fixture["id"].as_str().unwrap();
        id.starts_with("seq-ieee-") || id.starts_with("seq-time-")
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_term_controls() {
    let Some(gate) = support::gate("order_lane_term_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        matches!(
            fixture["id"].as_str().unwrap(),
            "seq-mixed"
                | "seq-mixed-errors"
                | "seq-invalid-boolean"
                | "seq-temporal"
                | "seq-precision"
                | "seq-unbound"
                | "seq-language"
                | "seq-nested"
                | "seq-construct-limit"
                | "seq-desc"
                | "seq-asc"
                | "seq-short"
        )
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_group_operand_controls() {
    let Some(gate) = support::gate("order_lane_group_operand_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        let id = fixture["id"].as_str().unwrap();
        id.starts_with("operand-") || id == "aggregate-group-having"
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_reduction_controls() {
    let Some(gate) = support::gate("order_lane_reduction_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        let id = fixture["id"].as_str().unwrap();
        id.starts_with("reduction-")
            || matches!(
                id,
                "path-sequence-aggregate-bag" | "path-alternative-aggregate-bag"
            )
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_fixed_chain_controls() {
    let Some(gate) = support::gate("order_lane_fixed_chain_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| fixture["id"].as_str().unwrap().starts_with("chain-"));
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_concat_controls() {
    let Some(gate) = support::gate("order_lane_concat_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        let id = fixture["id"].as_str().unwrap();
        id.starts_with("concat-") || id == "aggregate-group-concat-unambiguous"
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_structural_controls() {
    let Some(gate) = support::gate("order_lane_structural_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        matches!(
            fixture["id"].as_str().unwrap(),
            "reject-query-blank-node"
                | "reject-nullable-path-nested-quantifier"
                | "construct-bag-fresh"
                | "path-inverse"
                | "path-sequence"
                | "path-alternative-duplicates"
                | "path-negated-set"
                | "path-zero-length"
                | "path-zero-or-one"
                | "path-transitive-deduplicates"
                | "path-negated-both-orientations"
                | "path-negated-private-ask"
        )
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_local_structural_controls() {
    let Some(gate) = support::gate("order_lane_local_structural_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| fixture["id"].as_str().unwrap().starts_with("struct-"));
    support::complete(gate);
}

fn expression_family(fixture: &Value) -> Option<&'static str> {
    if fixture["id"] == "optional-filter-correlated" {
        return Some("merged");
    }
    if fragments()["expr.json"]["cases"]
        .as_array()
        .unwrap()
        .iter()
        .any(|case| case["id"] == fixture["id"])
    {
        return Some("promoted");
    }
    let id = fixture["id"].as_str().unwrap().strip_prefix("expr-")?;
    if id.starts_with("signed-") {
        assert!(fixture["signed_profile"].is_string());
        return Some(match id {
            "signed-filter"
            | "signed-in"
            | "signed-filter-mixed"
            | "signed-in-mixed"
            | "signed-filter-reject"
            | "signed-filter-limit"
            | "signed-in-wide"
            | "signed-in-type" => "private_predicates",
            name if name.starts_with("signed-scalars-") => "private_scalars",
            name if name.starts_with("signed-totals-") => "private_totals",
            name if name.starts_with("signed-wide-") => "private_wide",
            name if name.starts_with("signed-edges-") => "private_edges",
            name if name.starts_with("signed-tally-") => "private_tally",
            name if name.starts_with("signed-members-") => "private_members",
            name if name.starts_with("signed-guards-") => "private_guards",
            name if name.starts_with("signed-compare-") => "private_compare",
            name if name.starts_with("signed-widths-") => "private_widths",
            name if name.starts_with("signed-lex-") => "private_lex",
            name if name.starts_with("signed-truth-") => "private_truth",
            name if name.starts_with("signed-absent-") => "private_absent",
            name if name.starts_with("signed-choice-") => "private_choice",
            name if name.starts_with("signed-correlated-") => "private_correlated",
            name if name.starts_with("signed-search-") => "private_search",
            name if name.starts_with("signed-beyond-") => "private_beyond",
            name if name.starts_with("signed-order-") => "private_order",
            name if name.starts_with("signed-outer-") => "private_outer",
            name if name.starts_with("signed-limits-") => "private_limits",
            name if name.starts_with("signed-stamp-") => "private_stamp",
            name if name.starts_with("signed-optional-") => "private_optional",
            name if name.starts_with("signed-slots-") => "private_slots",
            name if name.starts_with("signed-instants-") => "private_instants",
            name if name.starts_with("signed-pairs-") => "private_pairs",
            name if name.starts_with("signed-buckets-") => "private_buckets",
            name if name.starts_with("signed-origins-") => "private_origins",
            "signed-branches-capture" => "private_branches_capture",
            name if name.starts_with("signed-branches-") => "private_branches",
            name if name.starts_with("signed-signedlist-") => "private_signedlist",
            name if name.starts_with("signed-exacteq-") => "private_exacteq",
            name if name.starts_with("signed-unequal-") => "private_unequal",
            name if name.starts_with("signed-nested-") => "private_nested",
            name if name.starts_with("signed-public-") => "private_public",
            name if name.starts_with("signed-sign-") => "private_sign",
            name if name.starts_with("signed-right-") => "private_right",
            name if name.starts_with("signed-schema-") => "private_schema",
            name if name.starts_with("signed-tagged-") => "private_tagged",
            "signed-lexical" => "private_text",
            "signed-chain" | "signed-iri" | "signed-relative" => "private_iri",
            "signed-date" | "signed-date-cast" => "private_calendar",
            "signed-pairs" | "signed-construct" | "signed-two" => "private_strings",
            "signed-hashes" => "private_hashes",
            "signed-case" => "private_case",
            "signed-math" | "signed-zero" | "signed-division" => "private_math",
            "signed-ieee"
            | "signed-product"
            | "signed-product-mixed"
            | "signed-scale"
            | "signed-round"
            | "signed-round-ieee" => "private_numeric",
            "signed-cast" | "signed-cast-columns" | "signed-numcast" | "signed-special" => {
                "private_casts"
            }
            "signed-sum" | "signed-sum-error" | "signed-key" | "signed-group-error"
            | "signed-groups" | "signed-total" | "signed-total-scale" | "signed-total-ieee" => {
                "private_groups"
            }
            name if name.starts_with("signed-extrema") => "private_groups",
            "signed-pattern" | "signed-substitution" => "private_pattern",
            _ => "signed",
        });
    }
    Some(match id {
        "fixed" | "hashes" => "constants",
        "kinds" | "test-filter" | "identity" | "branch" | "in" => "conditions",
        "arithmetic" | "arithmetic-filter" | "filter-width" | "divide-filter" | "rounding"
        | "precision" | "bind-error" | "mixed" => "arithmetic",
        "group" | "group-key" | "group-promoted" => "grouping",
        "calendar" | "timestamp" => "temporal",
        "casts" | "cast-decimal-wide" | "constructors" => "casts",
        "lexical" | "case" | "parts" => "strings",
        "search" | "private-selection" => "search",
        _ => panic!("unassigned expression case {id}"),
    })
}

fn is_expression_case(fixture: &Value) -> bool {
    expression_family(fixture).is_some()
}

// Keep the tool acquisition and completion calls explicit in each live
// test for the gate inventory. Every family uses the same controls.
fn execute_expression_family(family: &str) {
    execute_corpus_cases(|fixture| expression_family(fixture) == Some(family));
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_promoted() {
    let Some(gate) = support::gate("expression_corpus_promoted", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("promoted");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_constants() {
    let Some(gate) = support::gate("expression_corpus_constants", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("constants");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_conditions() {
    let Some(gate) = support::gate("expression_corpus_conditions", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("conditions");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_signed() {
    let Some(gate) = support::gate("expression_corpus_signed", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("signed");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_text() {
    let Some(gate) = support::gate("expression_corpus_private_text", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_text");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_iri() {
    let Some(gate) = support::gate("expression_corpus_private_iri", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_iri");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_calendar() {
    let Some(gate) = support::gate("expression_corpus_private_calendar", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_calendar");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_strings() {
    let Some(gate) = support::gate("expression_corpus_private_strings", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_strings");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_hashes() {
    let Some(gate) = support::gate("expression_corpus_private_hashes", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_hashes");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_case() {
    let Some(gate) = support::gate("expression_corpus_private_case", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_case");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_pattern() {
    let Some(gate) = support::gate("expression_corpus_private_pattern", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_pattern");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_predicates() {
    let Some(gate) = support::gate("expression_corpus_private_predicates", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_predicates");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_totals() {
    let Some(gate) = support::gate("expression_corpus_private_totals", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_totals");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_scalars() {
    let Some(gate) = support::gate("expression_corpus_private_scalars", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_scalars");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_wide() {
    let Some(gate) = support::gate("expression_corpus_private_wide", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_wide");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_edges() {
    let Some(gate) = support::gate("expression_corpus_private_edges", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_edges");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_tally() {
    let Some(gate) = support::gate("expression_corpus_private_tally", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_tally");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_members() {
    let Some(gate) = support::gate("expression_corpus_private_members", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_members");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_guards() {
    let Some(gate) = support::gate("expression_corpus_private_guards", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_guards");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_compare() {
    let Some(gate) = support::gate("expression_corpus_private_compare", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_compare");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_widths() {
    let Some(gate) = support::gate("expression_corpus_private_widths", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_widths");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_lex() {
    let Some(gate) = support::gate("expression_corpus_private_lex", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_lex");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_truth() {
    let Some(gate) = support::gate("expression_corpus_private_truth", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_truth");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_absent() {
    let Some(gate) = support::gate("expression_corpus_private_absent", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_absent");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_choice() {
    let Some(gate) = support::gate("expression_corpus_private_choice", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_choice");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_merged() {
    let Some(gate) = support::gate("expression_corpus_merged", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("merged");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_correlated() {
    let Some(gate) = support::gate("expression_corpus_private_correlated", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_correlated");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_search() {
    let Some(gate) = support::gate("expression_corpus_private_search", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_search");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_beyond() {
    let Some(gate) = support::gate("expression_corpus_private_beyond", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_beyond");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_order() {
    let Some(gate) = support::gate("expression_corpus_private_order", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_order");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_outer() {
    let Some(gate) = support::gate("expression_corpus_private_outer", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_outer");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_limits() {
    let Some(gate) = support::gate("expression_corpus_private_limits", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_limits");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_stamp() {
    let Some(gate) = support::gate("expression_corpus_private_stamp", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_stamp");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_optional() {
    let Some(gate) = support::gate("expression_corpus_private_optional", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_optional");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_slots() {
    let Some(gate) = support::gate("expression_corpus_private_slots", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_slots");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_instants() {
    let Some(gate) = support::gate("expression_corpus_private_instants", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_instants");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_pairs() {
    let Some(gate) = support::gate("expression_corpus_private_pairs", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_pairs");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_buckets() {
    let Some(gate) = support::gate("expression_corpus_private_buckets", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_buckets");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_origins() {
    let Some(gate) = support::gate("expression_corpus_private_origins", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_origins");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_branches() {
    let Some(gate) = support::gate("expression_corpus_private_branches", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_branches");
    support::complete(gate);
}

// The correlated plan expands the entire expression for every outer slot.
// Run it independently so a retry doesn't recompile the other branch cases.
#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_branches_capture() {
    let Some(gate) = support::gate(
        "expression_corpus_private_branches_capture",
        &["nargo", "bb"],
    ) else {
        return;
    };
    execute_expression_family("private_branches_capture");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_signedlist() {
    let Some(gate) = support::gate("expression_corpus_private_signedlist", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_signedlist");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_exacteq() {
    let Some(gate) = support::gate("expression_corpus_private_exacteq", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_exacteq");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_unequal() {
    let Some(gate) = support::gate("expression_corpus_private_unequal", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_unequal");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_nested() {
    let Some(gate) = support::gate("expression_corpus_private_nested", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_nested");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_public() {
    let Some(gate) = support::gate("expression_corpus_private_public", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_public");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_sign() {
    let Some(gate) = support::gate("expression_corpus_private_sign", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_sign");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_right() {
    let Some(gate) = support::gate("expression_corpus_private_right", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_right");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_schema() {
    let Some(gate) = support::gate("expression_corpus_private_schema", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_schema");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_tagged() {
    let Some(gate) = support::gate("expression_corpus_private_tagged", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_tagged");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_math() {
    let Some(gate) = support::gate("expression_corpus_private_math", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_math");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_numeric() {
    let Some(gate) = support::gate("expression_corpus_private_numeric", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_numeric");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_casts() {
    let Some(gate) = support::gate("expression_corpus_private_casts", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_casts");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_private_groups() {
    let Some(gate) = support::gate("expression_corpus_private_groups", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("private_groups");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_arithmetic() {
    let Some(gate) = support::gate("expression_corpus_arithmetic", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("arithmetic");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_grouping() {
    let Some(gate) = support::gate("expression_corpus_grouping", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("grouping");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_temporal() {
    let Some(gate) = support::gate("expression_corpus_temporal", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("temporal");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_casts() {
    let Some(gate) = support::gate("expression_corpus_casts", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("casts");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_strings() {
    let Some(gate) = support::gate("expression_corpus_strings", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("strings");
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn expression_corpus_search() {
    let Some(gate) = support::gate("expression_corpus_search", &["nargo", "bb"]) else {
        return;
    };
    execute_expression_family("search");
    support::complete(gate);
}

fn is_construct(fixture: &Value) -> bool {
    fixture["expected"]["result"]["Graph"].is_object()
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn construct_corpus_executes_with_altered_witness_controls() {
    let Some(gate) = support::gate(
        "construct_corpus_executes_with_altered_witness_controls",
        &["nargo", "bb"],
    ) else {
        return;
    };
    execute_corpus_cases(is_construct);
    support::complete(gate);
}

fn is_property_path_case(fixture: &Value) -> bool {
    fixture["features"]
        .as_array()
        .unwrap()
        .iter()
        .any(|feature| {
            let name = feature.as_str().unwrap();
            name.starts_with("paths_") || name == "nullable_path_composition"
        })
}

// Rebind the public statement too. Dropping only the result would test
// release equality without exercising completeness of the producing operator.
fn omit_answer(plan: &Plan, trace: &Trace) -> Option<(Trace, &'static str)> {
    use sparq_zk_query::{plan::Operator, plan_closed::ClosedOperator};
    let mut changed = trace.clone();
    match &mut changed.result {
        ResultValue::Select { rows, .. } if !rows.is_empty() => rows.clear(),
        ResultValue::Ask(value) if *value => *value = false,
        _ => return None,
    }
    let mut node = plan.result_node();
    let diagnostic = loop {
        changed.tables[node as usize].rows.clear();
        match &plan.nodes()[node as usize].operator {
            Operator::Project(input)
            | Operator::Distinct(input)
            | Operator::Slice { input, .. } => {
                node = *input;
            }
            Operator::Scan(_) => break "scan completeness or capacity",
            // Every group uses partitions, including COUNT without a lexical read.
            Operator::Closed(ClosedOperator::Group { keys, .. }) => {
                break if keys.is_empty() {
                    "global group"
                } else {
                    "missing group"
                };
            }
            _ => break "operator length",
        }
    };
    Some((changed, diagnostic))
}

fn execute_corpus_cases(in_scope: impl Fn(&Value) -> bool) {
    let corpus = corpus();
    let manifest = merged_manifest();
    let mut workspaces = std::collections::BTreeMap::new();
    let mut executed = 0;
    let passing: std::collections::BTreeSet<_> = manifest["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["status"] == "passing")
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    let scope: Vec<_> = corpus["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| in_scope(f) && f["expected"]["kind"] == "result")
        .filter(|f| passing.contains(f["id"].as_str().unwrap()) || corpus_plan(f).is_ok())
        .map(|f| f["id"].as_str().unwrap().to_owned())
        .collect();
    let mut part = case_part::CasePart::from_env(&scope);
    for fixture in corpus["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| in_scope(f))
    {
        let entry = manifest["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == fixture["id"])
            .unwrap();
        // In addition to the ratcheted claims, exercise every currently admitted
        // positive fixture so new lowering cannot bypass the differential runner.
        if fixture["expected"]["kind"] != "result" {
            continue;
        }
        let (plan, mode) = match corpus_plan(fixture) {
            Ok(plan) => plan,
            Err(_) if entry["status"] != "passing" => continue,
            Err(e) => panic!("{}: {e}", fixture["id"]),
        };
        let id = fixture["id"].as_str().unwrap();
        assert!(scope.iter().any(|s| s == id), "case outside its scope");
        if !part.selects(id) {
            continue;
        }
        let (data, trace, credential) = host_fixture(fixture, &plan);
        eprintln!("Executing {} ({mode:?})", fixture["id"]);
        let package = corpus_package(&plan, mode);
        let workspace = workspaces
            .entry(plan.hash_for(mode))
            .or_insert_with(|| Workspace::new(&package));
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let render = |t: &Trace, digest| {
            if mode == GenerationMode::Suite {
                signed_input(&plan, credential.as_ref().unwrap(), t, digest)
            } else {
                prover_toml(&plan, &data, &FixtureEncoder, t, [digest; 32], [3; 32]).unwrap()
            }
        };
        let input = render(&trace, 7);
        driver
            .execute(&input, "corpus")
            .unwrap_or_else(|e| panic!("{}: {e}", fixture["id"]));
        if mode == GenerationMode::Suite {
            if let Some((changed, diagnostic)) = omit_answer(&plan, &trace) {
                fixture_support::assert_execution_refused(
                    &driver,
                    &render(&changed, 7),
                    "omitted_rows",
                    diagnostic,
                );
                eprintln!("Omitted trace and answer rejected for {}", fixture["id"]);
            }
        }
        for (n, table) in trace.tables.iter().enumerate() {
            if plan.table_of(n as u32) != n as u32 {
                continue;
            }
            // Only the table changes. The signed openings stay in place, even
            // when no term has the altered identity.
            let name = format!("t{n} = ");
            let old = input.lines().find(|l| l.starts_with(&name)).unwrap();
            let altered = if table.rows.first().is_some_and(|row| !row.is_empty()) {
                let (before, rest) = old.split_once("enc = \"").unwrap();
                let (enc, after) = rest.split_once('"').unwrap();
                let digit = if enc.ends_with('0') { '1' } else { '0' };
                format!("{before}enc = \"{}{digit}\"{after}", &enc[..enc.len() - 1])
            } else {
                let mut changed = trace.clone();
                let rows = &mut changed.tables[n].rows;
                if rows.pop().is_none() {
                    rows.push(vec![
                        Cell::default();
                        plan.nodes()[n].output.variables.len()
                    ]);
                }
                let changed =
                    prover_toml(&plan, &data, &FixtureEncoder, &changed, [7; 32], [3; 32]);
                let changed = changed.unwrap();
                changed
                    .lines()
                    .find(|l| l.starts_with(&name))
                    .unwrap()
                    .to_owned()
            };
            assert_ne!(old, altered);
            let mutated = input.replacen(old, &altered, 1);
            let error = driver.execute(&mutated, "altered_table").unwrap_err();
            assert!(
                matches!(&error, sparq_zk_compose::driver::DriverError::Tool { tool, stderr }
                    if tool == "nargo execute" && !stderr.is_empty()),
                "{}, node {n}: {error}",
                fixture["id"]
            );
        }
        if plan.result_schema().order == sparq_zk_query::plan::CanonicalOrder::Sequence {
            let mut swapped = trace.clone();
            let ResultValue::Select { rows, .. } = &mut swapped.result else {
                panic!("sequence output requires SELECT");
            };
            if let Some(index) = rows.iter().position(|row| row != &rows[0]) {
                rows.swap(0, index);
                // Keep the bag, rebind the public statement, and leave all private inputs intact.
                let input = render(&swapped, 7);
                fixture_support::assert_execution_refused(
                    &driver,
                    &input,
                    "swapped_rows",
                    "canonical permutation",
                );
            }
        }
        fixture_support::assert_result_refused(&driver, &trace, |changed| {
            let query = fixture["query"].as_str().unwrap();
            if !query.starts_with("CONSTRUCT {}") {
                return render(changed, 7);
            }
            let render = |p: &sparq_zk_query::plan::Plan, t: &Trace| {
                prover_toml(p, &data, &FixtureEncoder, t, [7; 32], [3; 32])
            };
            let altered = render(&plan, changed);
            if let Some(body) = query.strip_prefix("CONSTRUCT {}") {
                // The host correctly rejects a nonempty result before rendering it.
                // A one-slot template with an absent variable has the same public inputs.
                // Only its projection has a table of its own. Take the public answer
                // with the extra row from there and run the ORIGINAL circuit.
                assert!(matches!(altered, Err(sparq_zk_query::Error::Capacity(_))));
                let query = format!("CONSTRUCT {{ ?absent ?absent ?absent }}{body}");
                let slot = lower(&query, bounds(fixture).unwrap()).unwrap();
                let mut substitute =
                    sparq_zk_query::interp::evaluate(&slot, &data, &FixtureEncoder).unwrap();
                let private = input.find("\ncredentials = ").unwrap();
                let honest = render(&slot, &substitute).unwrap();
                assert_eq!(honest.find("\ncredentials = "), Some(private));
                assert_eq!(honest[..private], input[..private]);
                substitute.result = changed.result.clone();
                let answer = render(&slot, &substitute).unwrap();
                let end = answer.find("\ncredentials = ").unwrap();
                return answer[..end].to_owned() + &input[private..];
            }
            altered.unwrap()
        });
        if uses_named_graph(&plan) {
            // Graph names are derived from the request digest.
            let other = graph_trace(&plan, &data, 8);
            driver
                .execute(&render(&other, 8), "alternate_graph_request")
                .unwrap();
        }
        executed += 1;
        part.passed(id);
        eprintln!("Corpus execution and controls passed for {}", fixture["id"]);
    }
    assert!(executed > 0, "no admitted corpus cases executed");
    part.finish();
}

/// Every passing plan by hash, with its mode and the cases that share it.
type PassingPrograms = std::collections::BTreeMap<[u8; 32], (Plan, GenerationMode, Vec<String>)>;

fn passing_programs() -> PassingPrograms {
    let corpus = corpus();
    let manifest = merged_manifest();
    let mut programs = PassingPrograms::new();
    for entry in manifest["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["status"] == "passing")
    {
        let fixture = corpus["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == entry["id"])
            .unwrap();
        let (plan, mode) = corpus_plan(fixture).unwrap();
        let program = programs
            .entry(plan.hash_for(mode))
            .or_insert((plan, mode, vec![]));
        program.2.push(entry["id"].as_str().unwrap().to_owned());
    }
    programs
}

fn representative_programs(programs: &PassingPrograms) -> std::collections::BTreeSet<String> {
    let sources = programs.values().map(|(plan, mode, cases)| {
        let source = representatives::main_source(&corpus_package(plan, *mode));
        (descriptors::plan_hash(plan, *mode), (cases.clone(), source))
    });
    representatives::representatives(&sources.collect())
}

#[test]
fn the_representative_programs_are_few_and_call_every_operator_family() {
    let programs = passing_programs();
    let chosen = representative_programs(&programs);
    let mut families = [std::collections::BTreeSet::new(), Default::default()];
    let mut cases = vec![];
    for (plan, mode, ids) in programs.values() {
        let source = representatives::main_source(&corpus_package(plan, *mode));
        let called = representatives::families(&source).into_iter();
        let called: Vec<_> = called.map(str::to_owned).collect();
        if chosen.contains(&descriptors::plan_hash(plan, *mode)) {
            families[1].extend(called.clone());
            cases.extend(ids.clone());
        }
        families[0].extend(called);
    }
    assert!(families[0].len() > 50, "{:?}", families[0]);
    assert_eq!(families[0], families[1]);
    for id in representatives::PINNED_CASES {
        assert!(cases.iter().any(|case| case == id), "{id} is not passing");
    }
    // The runs after merges compile each of them twice with both compilers.
    assert!(chosen.len() <= 60, "{} programs", chosen.len());
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn compiler_agreement_for_every_passing_plan() {
    let Some(gate) = support::gate(
        "compiler_agreement_for_every_passing_plan",
        &["nargo", "bb", "node"],
    ) else {
        return;
    };
    let mut programs = passing_programs();
    assert!(
        !programs.is_empty(),
        "compiler ratchet has no passing plans"
    );
    // One item is a program with the passing cases that share it.
    let item = |(plan, mode, cases): &(Plan, GenerationMode, Vec<String>)| {
        let mut cases = cases.clone();
        cases.sort();
        let program = descriptors::plan_hash(plan, *mode);
        format!("{program}={}", cases.join(","))
    };
    let scope: Vec<_> = programs.values().map(item).collect();
    let bounded = representative_programs(&programs);
    let bounded: Vec<_> = programs
        .values()
        .filter(|program| bounded.contains(&descriptors::plan_hash(&program.0, program.1)))
        .map(item)
        .collect();
    let mut part = case_part::CasePart::from_env_or_representative(&scope, &bounded);
    programs.retain(|_, program| part.selects(&item(program)));
    let mut compared = std::collections::BTreeMap::new();
    for (hash, program) in &programs {
        let (plan, mode, _) = program;
        let package = corpus_package(plan, *mode);
        let workspace = Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let artifact = driver.compile().unwrap();
        let cache = workspace.0.join("wasm-cache");
        let key_file = workspace.0.join("agreement.vk");
        std::fs::write(&key_file, driver.canonical_vk(&workspace.0).unwrap()).unwrap();
        // Every passing plan, XPath plans included, needs bytecode and key agreement.
        // One call checks both: the ABI and bytecode first, then the key.
        let output = support::live_tool(&gate, "node")
            .arg(root().join("zk/noir-query/compiler-agreement/check.mjs"))
            .arg(workspace.0.join(&package.name))
            .arg(&artifact)
            .arg(&key_file)
            .arg(&cache)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let record: Value =
            serde_json::from_slice(&std::fs::read(cache.join("compiler-agreement.json")).unwrap())
                .unwrap();
        assert_eq!(record["status"], "passing");
        assert_eq!(record["bytecode"], "identical");
        assert_eq!(record["key"], "identical");
        assert_eq!(record["program"], package.name);
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(std::fs::read(&artifact).unwrap())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        assert_eq!(record["native_artifact_digest"], digest);
        eprintln!("Compiler agreement {}: {record}", package.name);
        assert!(compared.insert(*hash, record).is_none());
        part.passed(&item(program));
    }
    assert_eq!(
        compared.keys().collect::<Vec<_>>(),
        programs.keys().collect::<Vec<_>>()
    );
    part.finish();
    support::complete(gate);
}

fn signed_input(plan: &Plan, credential: &Credential, trace: &Trace, digest: u8) -> String {
    sparq_zk_query::witness::prover_toml_suite_fixture(
        plan,
        std::slice::from_ref(credential),
        trace,
        [digest; 32],
        [3; 32],
        authenticated::issuer_root(),
    )
    .unwrap()
}

fn uses_named_graph(plan: &Plan) -> bool {
    use sparq_zk_query::{plan::Operator, plan_closed::ClosedOperator};
    plan.nodes().iter().any(|node| {
        matches!(
            node.operator,
            Operator::Closed(ClosedOperator::Graph { .. } | ClosedOperator::GraphScan { .. })
        )
    })
}

fn graph_trace(plan: &Plan, cells: &[CredentialCells], digest: u8) -> Trace {
    sparq_zk_query::credential_graphs::evaluate_cells_for_request(
        plan,
        cells,
        &FixtureEncoder,
        [digest; 32],
    )
    .unwrap()
}

/// The prover keeps an integer exact where the engine rounds it. Such a
/// fixture records both answers.
fn assert_engine_deviation(query: &str, rdf: &str, rows: &[Value], fixture: &Value) {
    let graph = sparq_core::Graph::load_str(rdf, "ntriples").unwrap();
    let mut engine: Vec<Vec<_>> = sparq_engine::query(&graph, query)
        .unwrap()
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|t| t.as_ref().map(ToString::to_string))
                .collect()
        })
        .collect();
    let mut expected: Vec<Vec<_>> = rows
        .iter()
        .map(|row| {
            let terms = row.as_array().unwrap().iter();
            terms.map(|t| t.as_str().map(str::to_owned)).collect()
        })
        .collect();
    engine.sort();
    expected.sort();
    assert_eq!(engine, expected, "{}", fixture["id"]);
    assert_ne!(
        fixture["expected"]["result"]["Select"]["rows"],
        fixture["expected"]["result"]["Select"]["engine_rows"],
        "{} needs no engine_rows",
        fixture["id"]
    );
}

fn host_fixture(
    fixture: &Value,
    plan: &sparq_zk_query::plan::Plan,
) -> (Vec<CredentialCells>, Trace, Option<Credential>) {
    let query = fixture["query"].as_str().unwrap();
    // A fixture with a named difference from the engine carries the query whose
    // engine answer is the answer that this method defines.
    let engine = fixture
        .get("engine_query")
        .map_or(query, |query| query.as_str().unwrap());
    let rdf = fixture
        .get("dataset")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| {
            std::fs::read_to_string(root().join("zk/sparql-evaluator/fixtures/conformance/core.nt"))
                .unwrap()
        });
    // The operator fixture permits an empty slot. The credential suite
    // requires a nonempty document, so there is nothing to sign in this case.
    let (cells, signed) = if rdf.is_empty() {
        assert!(fixture.get("signed_profile").is_none());
        (dataset(&rdf).0, None)
    } else {
        let credential = authenticated::sign(&rdf, 0);
        assert_eq!(
            credential.issuer_root().unwrap(),
            authenticated::issuer_root()
        );
        let cells = if fixture.get("signed_profile").is_some() {
            credential
                .cells_with_profile(0, plan.opening_profile())
                .unwrap()
        } else {
            credential.cells(0).unwrap()
        };
        (vec![cells], Some(credential))
    };
    let (_, vocabulary) = dataset(&rdf);
    let named_graph = uses_named_graph(plan);
    let mut trace = if named_graph {
        graph_trace(plan, &cells, 7)
    } else {
        evaluate_with_vocabulary(plan, &cells, &FixtureEncoder, vocabulary.clone())
            .unwrap_or_else(|e| panic!("{}: {e}", fixture["id"]))
    };
    if let Some(expected) = fixture["expected"]["result"]["Graph"]["ntriples"].as_str() {
        let answer = trace.release(plan, &vocabulary, &FixtureEncoder).unwrap();
        assert_eq!(
            answer,
            sparq_zk_query::answer::Answer::Construct {
                ntriples: expected.into(),
            },
            "{query}"
        );
        assert_eq!(
            answer.encode_for_plan(plan).unwrap(),
            trace.witness_result(plan).unwrap()
        );
        fixture_support::assert_engine_graph(engine, &rdf, &answer);
        return (cells, trace, signed);
    }
    if is_expression_case(fixture) {
        let answer = trace.release(plan, &vocabulary, &FixtureEncoder).unwrap();
        assert_eq!(
            answer.encode_for_plan(plan).unwrap(),
            trace.witness_result(plan).unwrap(),
            "{query}"
        );
    }
    let sequence = fixture["expected"]["result"]["Select"]["order"] == "Sequence";
    use sparq_zk_query::{plan::Operator, plan_closed::ClosedOperator};
    let grouped = plan.nodes().iter().any(|node| {
        matches!(
            node.operator,
            Operator::Concat { .. } | Operator::Closed(ClosedOperator::Group { .. })
        )
    });
    if sequence || grouped {
        // Include computed terms even when a group feeds an ordered subquery.
        let (_, vocabulary) = dataset(&rdf);
        let answer = trace.release(plan, &vocabulary, &FixtureEncoder).unwrap();
        let encoded = answer.encode_for_plan(plan).unwrap();
        if grouped {
            assert_eq!(encoded, trace.witness_result(plan).unwrap());
        }
        if sequence {
            // The complete RDF release also checks lexical order of IRIs.
            assert_eq!(encoded, trace.result);
            let mut released = trace.clone();
            released.result = answer.encode(&FixtureEncoder).unwrap();
            assert_expected(&released, fixture);
            if fixture["expected"]["result"]["Select"]["engine_rows"].is_null() {
                fixture_support::assert_engine_sequence(engine, &rdf, &answer);
            }
        }
    }
    if !sequence {
        assert_expected(&trace, fixture);
    }
    if named_graph {
        // Mirror the single signed credential in the merged default graph
        // and one presentation-local named graph for the engine oracle.
        let mut quads = rdf.clone();
        for triple in oxttl::NTriplesParser::new().for_reader(rdf.as_bytes()) {
            quads.push_str(&format!("\n{} _:g0 .", triple.unwrap()));
        }
        let graph = sparq_core::Graph::load_dataset(&quads, "nquads").unwrap();
        fixture_support::assert_engine_on_graph(engine, &graph, &trace.result, &FixtureEncoder);
    } else if let Some(rows) = fixture["expected"]["result"]["Select"]["engine_rows"].as_array() {
        assert_engine_deviation(engine, &rdf, rows, fixture);
    } else {
        fixture_support::assert_engine(engine, &rdf, &trace.result);
    }
    (cells, trace, signed)
}

#[test]
fn graph_trace_rebinds_hidden_graphs_without_changing_the_projected_answer() {
    use sparq_zk_query::credential::credential_graph;
    let corpus = corpus();
    let fixture = corpus["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == "expr-signed-origins-graph")
        .unwrap();
    let (plan, mode) = corpus_plan(fixture).unwrap();
    assert_eq!(mode, GenerationMode::Suite);
    assert!(uses_named_graph(&plan));
    let (cells, trace, _) = host_fixture(fixture, &plan);
    let alternate = graph_trace(&plan, &cells, 8);
    assert_eq!(trace.result, alternate.result);
    let contains = |view: &Trace, digest| {
        let graph = credential_graph([digest; 32], 0).unwrap();
        view.tables
            .iter()
            .any(|table| table.rows.iter().any(|row| row.contains(&graph)))
    };
    assert!(contains(&trace, 7) && !contains(&trace, 8));
    assert!(contains(&alternate, 8) && !contains(&alternate, 7));
}

#[test]
fn every_corpus_capture_addresses_an_input_slot() {
    use sparq_zk_query::{plan::Operator, plan_closed::ClosedOperator};
    let mut checked = 0;
    for fixture in corpus()["cases"].as_array().unwrap() {
        let Ok((plan, mode)) = corpus_plan(fixture) else {
            continue;
        };
        if plan.form() == sparq_zk_query::plan::ResultForm::Select {
            assert_eq!(
                sparq_zk_query::statement::Layout::new(&plan).rows,
                plan.result_schema().capacity as usize,
                "{}",
                fixture["id"]
            );
        }
        for node in plan.nodes() {
            if let Operator::Closed(ClosedOperator::Capture { input, row, .. }) = node.operator {
                let capacity = plan.nodes()[input as usize].output.capacity;
                assert!(row < capacity, "{}: {row} >= {capacity}", fixture["id"]);
                checked += 1;
            }
        }
        corpus_package(&plan, mode);
    }
    assert!(checked > 0);
}

#[test]
fn admitted_corpus_suite_inputs_match_both_host_oracles() {
    for fixture in corpus()["cases"].as_array().unwrap() {
        if fixture["expected"]["kind"] == "result" {
            if let Ok((plan, mode)) = corpus_plan(fixture) {
                let (data, trace, credential) = host_fixture(fixture, &plan);
                if mode == GenerationMode::Suite {
                    let signed = credential.as_ref().unwrap();
                    let honest = signed_input(&plan, signed, &trace, 7);
                    if let Some((changed, _)) = omit_answer(&plan, &trace) {
                        let omitted = signed_input(&plan, signed, &changed, 7);
                        let table = format!("t{} = ", plan.table_of(plan.result_node()));
                        for field in ["result = ", &table] {
                            let before = honest.lines().find(|l| l.starts_with(field)).unwrap();
                            let after = omitted.lines().find(|l| l.starts_with(field)).unwrap();
                            assert!(before != after, "{} kept {field}", fixture["id"]);
                        }
                    }
                } else {
                    prover_toml(&plan, &data, &FixtureEncoder, &trace, [7; 32], [3; 32])
                        .unwrap_or_else(|e| panic!("{}: {e}", fixture["id"]));
                }
            }
        }
    }
}
