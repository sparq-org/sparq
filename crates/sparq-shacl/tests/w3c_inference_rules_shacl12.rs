//! Pinned SHACL 1.2 inference rules: inferred graph, validation report or failure.
#[path = "support/rules_suite.rs"]
mod suite;
mod support;
use oxrdf::Term;
use sparq_shacl::view::GraphView;
use std::path::PathBuf;
use std::process::Command;
use suite::Score;
use support::manifest::{iri, load, object, suite_root, term_path as path, MF, RDF_TYPE, SHT};
use support::Outcome;

#[test]
fn w3c_inference_rules_shacl12() {
    let manifest = match std::env::var_os("SPARQ_SHACL_INFERENCE_MANIFEST") {
        Some(path) => PathBuf::from(path),
        None => {
            let Some(root) = suite_root("shacl12-test-suite/tests/inference-rules") else {
                return;
            };
            root.join("manifest.ttl")
        }
    };
    let mut score = Score::new(manifest.parent().unwrap());
    score.walk(&manifest, run);
    let reporting = std::env::var_os("SPARQ_EARL_OUT").is_some();
    score.finish("SHACL 1.2 inference rules", inference_ratchet(reporting));
}

fn inference_ratchet(reporting: bool) -> Option<[usize; 4]> {
    const ENTRIES: usize = 48;
    if reporting {
        None
    } else if cfg!(feature = "shacl-af") {
        Some([ENTRIES, ENTRIES, 0, 0])
    } else {
        Some([ENTRIES, 0, 0, ENTRIES])
    }
}

#[test]
fn inference_runner_reports_an_alternate_census_and_rejects_it_at_the_gate() {
    let manifest =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inference-earl.ttl");
    let tsv = std::env::temp_dir().join(format!(
        "sparq-inference-earl-{}.tsv",
        oxrdf::BlankNode::default().as_str()
    ));
    let runner = std::env::current_exe().unwrap();
    let run = |reporting| {
        let mut command = Command::new(&runner);
        command
            .args(["--exact", "w3c_inference_rules_shacl12", "--nocapture"])
            .env("SPARQ_SHACL_INFERENCE_MANIFEST", &manifest)
            .env_remove("SPARQ_EARL_OUT");
        if reporting {
            command.env("SPARQ_EARL_OUT", &tsv);
        }
        command.output().unwrap()
    };

    std::fs::File::create_new(&tsv).unwrap();
    let report = run(true);
    let rows = std::fs::read_to_string(&tsv);
    std::fs::remove_file(&tsv).unwrap();
    let report_output = String::from_utf8(report.stdout).unwrap();
    assert!(
        report.status.success(),
        "{report_output}\n{}",
        String::from_utf8_lossy(&report.stderr)
    );
    assert!(report_output
        .lines()
        .any(|line| line == "CENSUS_COMPLETE 1"));
    assert_eq!(rows.unwrap(), "urn:example:inference-earl\tfailed\n");

    let gate = run(false);
    let gate_output = String::from_utf8(gate.stdout).unwrap();
    let gate_error = String::from_utf8(gate.stderr).unwrap();
    assert!(!gate.status.success(), "{gate_output}");
    assert!(
        gate_error.contains("Manifest census changed"),
        "{gate_error}"
    );
    assert!(!gate_output.contains("CENSUS_COMPLETE"), "{gate_output}");
}

fn run(view: &GraphView, entry: &Term) -> Result<Outcome, String> {
    let types = view.objects(entry, RDF_TYPE);
    if !types.contains(&iri(&format!("{SHT}Infer")))
        && !types.contains(&iri(&format!("{SHT}Validate")))
    {
        return Err("Unsupported test type".into());
    }
    let action = object(view, entry, MF, "action")?;
    let data = load(&path(&object(view, &action, SHT, "dataGraph")?)?)?;
    let shapes = load(&path(&object(view, &action, SHT, "shapesGraph")?)?)?;
    let expected = object(view, entry, MF, "result")?;
    #[cfg(not(feature = "shacl-af"))]
    {
        let _ = (data, shapes, expected);
        Ok(Outcome::Skip("shacl-af disabled".into()))
    }
    #[cfg(feature = "shacl-af")]
    {
        use support::manifest::SH;
        if types.contains(&iri(&format!("{SHT}Validate"))) {
            let result = sparq_shacl::validate_strict(&data, &shapes);
            if expected == iri(&format!("{SHT}Failure")) {
                return Ok(if result.is_err() {
                    Outcome::Pass
                } else {
                    Outcome::Fail("Expected validation failure".into())
                });
            }
            let report = result.map_err(|e| e.to_string())?;
            // This folder's reports contain no results. Check that, rather than
            // accepting a conforms flag while ignoring unexpected result nodes.
            let expected_results = view.objects(&expected, &format!("{SH}result"));
            if !expected_results.is_empty() {
                return Err("Report result comparison not implemented".into());
            }
            let conforms = object(view, &expected, SH, "conforms")?;
            return Ok(
                if conforms == oxrdf::Literal::from(report.conforms).into()
                    && report.results.is_empty()
                {
                    Outcome::Pass
                } else {
                    Outcome::Fail(format!(
                        "Unexpected validation report: {}",
                        report.to_text()
                    ))
                },
            );
        }
        let set = view.object(&action, &format!("{SHT}ruleSet"));
        let result = sparq_shacl::rules12::apply_rules(&data, &shapes, set.as_ref());
        if expected == iri(&format!("{SHT}Failure")) {
            return Ok(if result.is_err() {
                Outcome::Pass
            } else {
                Outcome::Fail("Expected rule failure".into())
            });
        }
        let inferred = result?;
        let expected = suite::expected_graph(view, &expected)?;
        Ok(if suite::isomorphic(inferred.triples.clone(), expected.clone()) {
            Outcome::Pass
        } else {
            Outcome::Fail(format!(
                "Inferred graphs differ: expected {expected:?}; got {:?}",
                inferred.triples
            ))
        })
    }
}
