//! SPARQL-RL syntax, preparation and inference against the complete pinned census.
#[path = "support/rules_suite.rs"]
mod suite;
mod support;
use oxrdf::Term;
use sparq_core::Graph;
use sparq_shacl::view::GraphView;
use suite::{expected_graph, Score, SRLT};
use support::manifest::{iri, load, object, suite_root, term_path as path, MF, RDF_TYPE};
use support::Outcome;

#[test]
fn w3c_sparql_rl_shacl12() {
    let reporting = std::env::var_os("SPARQ_EARL_OUT").is_some();
    let Some(root) = suite_root("shacl12-test-suite/tests/sparql-rl") else {
        return;
    };
    let mut score = Score::new(&root);
    if reporting {
        // Follow the report revision's manifest, including cases outside the pinned gate.
        score.walk(&root.join("manifest-sparql-rl.ttl"), run);
        score.finish("SPARQL-RL", None);
        return;
    }
    const CENSUS: [(&str, usize); 6] = [
        ("eval", 66),
        ("eval2", 4),
        ("examples", 5),
        ("stratification", 21),
        ("syntax", 212),
        ("wellformed", 86),
    ];
    for (group, _) in CENSUS {
        score.walk(&root.join(group).join("manifest.ttl"), run);
    }
    score.board.report("SPARQL-RL");
    // The whole map, so entries of a nested manifest cannot go unchecked.
    let expected = CENSUS
        .map(|(group, total)| {
            let counts = if cfg!(feature = "sparql-rl") {
                [total, 0, 0]
            } else {
                [0, total, 0]
            };
            (group.to_string(), counts)
        })
        .into();
    assert_eq!(score.board.groups, expected, "pass/fail/skip per group");
}
fn run(view: &GraphView, entry: &Term) -> Result<Outcome, String> {
    let types = view.objects(entry, RDF_TYPE);
    let kind = [
        "RulesEvalTest",
        "RulesPositiveSyntaxTest",
        "RulesNegativeSyntaxTest",
        "RulesPositiveWellFormednessTest",
        "RulesNegativeWellFormednessTest",
        "RulesPositiveStratificationTest",
        "RulesNegativeStratificationTest",
    ]
    .into_iter()
    .find(|kind| types.contains(&iri(&format!("{SRLT}{kind}"))))
    .ok_or("Unknown SPARQL-RL test type")?;
    let action = object(view, entry, MF, "action")?;
    #[cfg(feature = "sparql-rl")]
    {
        use sparq_shacl::sparql_rl::{check_well_formed, infer, stratify, RuleErrorKind};
        if kind == "RulesEvalTest" {
            let file = path(&object(view, &action, SRLT, "ruleset")?)?;
            let source = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
            let data = load(&path(&object(view, &action, SRLT, "data")?)?)?;
            let expected = expected_graph(view, &object(view, entry, MF, "result")?)?;
            let actual = infer(&data, &source, &format!("file://{}", file.display()))
                .map_err(|e| e.to_string())?;
            return if suite::isomorphic(actual, expected) {
                Ok(Outcome::Pass)
            } else {
                Err("Inferred graph mismatch".into())
            };
        }
        let file = path(&action)?;
        let source = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
        let base = format!("file://{}", file.display());
        if matches!(kind, "RulesPositiveSyntaxTest" | "RulesNegativeSyntaxTest") {
            return syntax_outcome(&source, &base, kind == "RulesPositiveSyntaxTest");
        }
        let (result, expected_error, positive) = match kind {
            "RulesPositiveWellFormednessTest" | "RulesNegativeWellFormednessTest" => (
                check_well_formed(&source, &base),
                RuleErrorKind::WellFormedness,
                kind == "RulesPositiveWellFormednessTest",
            ),
            "RulesPositiveStratificationTest" | "RulesNegativeStratificationTest" => (
                stratify(&source, &base).map(|_| ()),
                RuleErrorKind::Stratification,
                kind == "RulesPositiveStratificationTest",
            ),
            _ => return Err("Unknown language stage".into()),
        };
        match (positive, result) {
            (true, Ok(())) => Ok(Outcome::Pass),
            (false, Err(e)) if e.kind == expected_error => Ok(Outcome::Pass),
            (_, Err(e)) => Err(e.to_string()),
            (false, Ok(())) => Err("Accepted negative semantic test".into()),
        }
    }
    #[cfg(not(feature = "sparql-rl"))]
    {
        if kind == "RulesEvalTest" {
            std::fs::read_to_string(path(&object(view, &action, SRLT, "ruleset")?)?)
                .map_err(|e| e.to_string())?;
            let _ = load(&path(&object(view, &action, SRLT, "data")?)?)?;
            let _ = expected_graph(view, &object(view, entry, MF, "result")?)?;
        } else {
            std::fs::read_to_string(path(&action)?).map_err(|e| e.to_string())?;
        }
        Err(format!("SPARQL-RL {kind}: language processor unavailable"))
    }
}

#[cfg(feature = "sparql-rl")]
fn syntax_outcome(source: &str, base: &str, positive: bool) -> Result<Outcome, String> {
    use sparq_shacl::sparql_rl::{parse, ErrorKind};
    match (positive, parse(source, base)) {
        (true, Ok(_)) => Ok(Outcome::Pass),
        (false, Err(e)) if e.kind == ErrorKind::Syntax => Ok(Outcome::Pass),
        (true, Err(e)) | (false, Err(e)) => Err(e.to_string()),
        (false, Ok(_)) => Err("Accepted negative syntax test".into()),
    }
}

#[test]
fn unsupported_negative_tests_are_not_successful_rejections() {
    for kind in [
        #[cfg(not(feature = "sparql-rl"))]
        "RulesPositiveSyntaxTest",
        #[cfg(not(feature = "sparql-rl"))]
        "RulesNegativeSyntaxTest",
        "RulesPositiveWellFormednessTest",
        "RulesNegativeWellFormednessTest",
        "RulesPositiveStratificationTest",
        "RulesNegativeStratificationTest",
    ] {
        let text = format!(
            "<urn:test> a <{SRLT}{kind}> ; <{MF}action> <file://{}/Cargo.toml> .",
            env!("CARGO_MANIFEST_DIR")
        );
        let graph = Graph::load_str(&text, "turtle").unwrap();
        assert!(run(&GraphView::new(&graph), &iri("urn:test")).is_err());
    }
}

#[cfg(feature = "sparql-rl")]
#[test]
fn syntax_runner_checks_both_polarities_and_does_not_count_limits_as_rejections() {
    let valid = "RULE {} WHERE {}";
    let invalid = "RULE {} WHERE";
    let base = "http://example.org/";
    assert!(matches!(
        syntax_outcome(valid, base, true),
        Ok(Outcome::Pass)
    ));
    assert!(matches!(
        syntax_outcome(invalid, base, false),
        Ok(Outcome::Pass)
    ));
    assert!(syntax_outcome(valid, base, false).is_err());
    assert!(syntax_outcome(invalid, base, true).is_err());
    let deep = format!(
        "RULE {{}} WHERE {{ FILTER({}1{}) }}",
        "(".repeat(100),
        ")".repeat(100)
    );
    assert!(syntax_outcome(&deep, base, false).is_err());
}
