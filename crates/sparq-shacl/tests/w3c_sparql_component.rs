//! (sq-wys) Manifest-driven runner for the W3C SHACL-SPARQL
//! `sparql/component/*` sub-suite — custom SPARQL-based constraint COMPONENTS
//! (SHACL §6: `sh:parameter` + `sh:validator`/`sh:nodeValidator`/
//! `sh:propertyValidator`).
//!
//! This sub-suite was historically out of scope for the sibling `w3c_sparql.rs`
//! runner for two reasons, both now resolved:
//!   1. the component tests carry `owl:imports <http://datashapes.org/dash>`,
//!      which an offline harness cannot dereference — resolved here by merging a
//!      pinned, MINIMAL vendored excerpt (`tests/vendor/dash.ttl`) for that IRI;
//!   2. `sh:propertyValidator` needs `$PATH` pre-bound to the property shape's
//!      path — now done in the model (a per-shape validator re-parse).
//!
//! Only `mf:status sht:approved` entries are asserted, matching W3C
//! test-suite convention (a `sht:proposed` entry is informational and may be
//! internally inconsistent); they are still RUN and reported, just not gated.
//!
//! The suite is fetched by `./fetch-shacl-tests.sh` (gitignored); when absent
//! this test SKIPS itself so `cargo test --workspace` stays green on a fresh
//! checkout. Comparison policy mirrors `w3c_sparql.rs`.

mod support;

use sparq_core::Graph;
use sparq_shacl::validate;
use sparq_shacl::view::GraphView;
use std::path::{Path, PathBuf};
use support::manifest::{file_iri, iri, load, suite_root, Entry, Scoreboard, MF, SHT};
use support::report::compare_report;
use support::Outcome;

const OWL_IMPORTS: &str = "http://www.w3.org/2002/07/owl#imports";
const DASH: &str = "http://datashapes.org/dash";

/// Pass-count floor for the `sh:sparql` COMPONENT sub-suite at the
/// pinned suite commit (`sq-wys`). A ratchet: it may only RISE. The three
/// `sht:approved` entries (validator-001, optional-001,
/// propertyValidator-select-001) all pass; `nodeValidator-001` is `sht:proposed`
/// (and internally inconsistent) so it is reported but not gated.
const COMPONENT_PASS_FLOOR: usize = 3;

fn vendored_dash() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vendor/dash.ttl")
}

#[test]
fn w3c_shacl_sparql_component() {
    let Some(root) = suite_root("data-shapes-test-suite/tests/sparql/component") else {
        return;
    };
    let mut score = Scoreboard::new(&root);
    score.walk_with(&root.join("manifest.ttl"), load_with_dash, run_entry);
    let [pass, fail, _] = score.report("W3C SHACL-SPARQL (component)");
    assert_eq!(
        fail, 0,
        "SHACL-SPARQL component (approved) regressions: {fail} failing"
    );
    assert!(
        pass >= COMPONENT_PASS_FLOOR,
        "SHACL-SPARQL component pass count regressed: {pass} < floor {COMPONENT_PASS_FLOOR}"
    );
}

/// Loads `path`, then resolves any `owl:imports <http://datashapes.org/dash>` by
/// merging the pinned vendored dash excerpt (the offline harness cannot
/// dereference the live IRI). Other imports are left unresolved (none of the
/// component tests carry any).
fn load_with_dash(path: &Path) -> Result<Graph, String> {
    let g = load(path)?;
    let imports_dash = GraphView::new(&g)
        .triples(None, Some(OWL_IMPORTS), Some(&iri(DASH)))
        .into_iter()
        .next()
        .is_some();
    if !imports_dash {
        return Ok(g);
    }
    // Merge the file's triples with the vendored dash, preserving the file's base.
    let dash_path = vendored_dash();
    let dash_text = std::fs::read_to_string(&dash_path)
        .map_err(|e| format!("read vendored dash {}: {e}", dash_path.display()))?;
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let merged = format!("{text}\n{dash_text}");
    sparq_shacl::load_turtle_with_base(&merged, &file_iri(path))
}

fn run_entry(entry: &Entry) -> Result<Outcome, String> {
    if !entry.is_a("Validate") {
        return Ok(Outcome::Skip("not sht:Validate".into()));
    }
    let [data, shapes] = entry.action_graphs()?;
    let report = validate(
        data.as_ref().unwrap_or(entry.graph),
        shapes.as_ref().unwrap_or(entry.graph),
    );
    let outcome = compare_report(entry, &report, false)?;
    // Only ASSERT on approved entries: a proposed entry that fails is a SKIP.
    let approved = entry.object(MF, "status").ok() == Some(iri(&format!("{SHT}approved")));
    Ok(match outcome {
        Outcome::Fail(why) if !approved => Outcome::Skip(format!("proposed (not gated): {why}")),
        outcome => outcome,
    })
}
