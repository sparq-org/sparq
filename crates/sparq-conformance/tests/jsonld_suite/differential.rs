//! Non-EARL comparison. Disagreement needs evidence before either parser gets credit.
use super::{common::*, remote::ManifestLoader, to_rdf};
use oxrdf::{dataset::CanonicalizationAlgorithm::Unstable, Dataset};
use sparq_jsonld::{DocumentLoader, Json, JsonLdOptions, NoopLoader, ProcessingMode};
use std::{fs, path::Path};

#[path = "fixtures.rs"]
mod fixtures;

type Outcome = Result<Dataset, String>;

enum Oracle<'a> {
    Dataset(&'a Dataset),
    PositiveSyntax,
    None,
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Same,
    BothRejected,
    NativeRight,
    OxjsonldRight,
    LenientAcceptance,
}

// For fixtures without W3C expectations, test for exactly one known RDF 1.2
// difference. Removing only direction must make the complete datasets isomorphic.
fn only_direction(native: &Dataset, ox: &Dataset) -> bool {
    let mut projected = Dataset::new();
    for q in ox.iter() {
        let mut q = q.into_owned();
        if let oxrdf::Term::Literal(lit) = &q.object {
            if lit.direction().is_some() {
                q.object = oxrdf::Literal::new_language_tagged_literal(
                    lit.value(),
                    lit.language().unwrap(),
                )
                .unwrap()
                .into();
            }
        }
        projected.insert(&q);
    }
    projected.canonicalize(Unstable);
    projected == *native
}

#[derive(Default)]
struct Report {
    total: usize,
    same: usize,
    rejected: usize,
    differences: Vec<(String, Verdict)>,
    misses: Vec<String>,
    unclassified: Vec<String>,
}

impl Report {
    fn record(&mut self, id: &str, native: Outcome, ox: Outcome, oracle: Oracle<'_>) {
        use Verdict::*;
        self.total += 1;
        let verdict = match (&native, &ox, oracle) {
            (Ok(a), Ok(b), Oracle::Dataset(want)) if a == b && a == want => Same,
            (Ok(ds), _, Oracle::Dataset(want)) if ds == want => NativeRight,
            (_, Ok(ds), Oracle::Dataset(want)) if ds == want => OxjsonldRight,
            (_, _, Oracle::Dataset(_)) | (Err(_), Err(_), Oracle::PositiveSyntax) => {
                self.misses.push(id.into());
                return;
            }
            (Ok(a), Ok(b), _) if a == b => Same,
            (Err(_), Err(_), Oracle::None) => BothRejected,
            (Ok(_), Err(_), Oracle::PositiveSyntax) => NativeRight,
            (Err(_), Ok(_), Oracle::PositiveSyntax) => OxjsonldRight,
            (Ok(a), Ok(b), Oracle::None) if only_direction(a, b) => OxjsonldRight,
            (Ok(_), Err(_), Oracle::None) | (Err(_), Ok(_), Oracle::None) => LenientAcceptance,
            _ => {
                self.unclassified.push(id.into());
                return;
            }
        };
        match verdict {
            Same => self.same += 1,
            BothRejected => self.rejected += 1,
            _ => {
                println!(
                    "DIFF {id} {verdict:?} native={:?} oxjsonld={:?}",
                    native.as_ref().map(Dataset::len),
                    ox.as_ref().map(Dataset::len)
                );
                self.differences.push((id.into(), verdict));
            }
        }
    }

    fn finish(&self, name: &str) {
        println!(
            "DIFFERENTIAL {name} total={} same={} both_rejected={} differences={} misses={} unclassified={}",
            self.total,
            self.same,
            self.rejected,
            self.differences.len(),
            self.misses.len(),
            self.unclassified.len()
        );
        assert!(self.total > 0, "empty {name} corpus");
        assert!(
            self.misses.is_empty(),
            "{name}: neither reader matched the oracle: {:?}",
            self.misses
        );
        assert!(
            self.unclassified.is_empty(),
            "{name}: unclassified differences: {:?}",
            self.unclassified
        );
        assert_eq!(
            self.total,
            self.same + self.rejected + self.differences.len()
        );
    }
}

fn native(text: &str, options: &JsonLdOptions, loader: &dyn DocumentLoader) -> Outcome {
    let input = Json::parse(text).map_err(|e| e.to_string())?;
    // to_rdf performs expansion itself, including expandContext and remote loading.
    to_rdf::native_dataset(&input, options, loader).map_err(|e| e.to_string())
}

fn positives(root: &Path) -> Report {
    let mut report = Report::default();
    for e in read_manifest(root, "toRdf")
        .unwrap()
        .into_iter()
        .filter(|e| !e.is_negative && !e.types.iter().any(|t| t.ends_with(":NegativeSyntaxTest")))
    {
        let text = fs::read_to_string(root.join(&e.input)).unwrap();
        let mut opts = to_rdf::native_options(root, &e).unwrap();
        if e.processing_mode.as_deref() == Some("json-ld-1.0")
            || e.spec_version.as_deref() == Some("json-ld-1.0")
        {
            opts.processing_mode = ProcessingMode::JsonLd10;
        }
        let loader = ManifestLoader::new(root, &e);
        let ox = jsonld_to_canonical_dataset(&text, &doc_base(&e));
        let expected = e
            .expect
            .as_ref()
            .map(|path| fs::read_to_string(root.join(path)).unwrap());
        let generalized = e.requires.as_deref() == Some("GeneralizedRdf")
            || e.options["produceGeneralizedRdf"] == true;
        let (got, want) = if generalized {
            opts.produce_generalized_rdf = true;
            let got = Json::parse(&text)
                .map_err(|e| e.to_string())
                .and_then(|input| {
                    sparq_jsonld::to_rdf::to_rdf(&input, &opts, &loader).map_err(|e| e.to_string())
                })
                .map(|quads| {
                    use sparq_jsonld::from_rdf::RdfTerm;
                    let mut ds = Dataset::new();
                    for mut q in quads {
                        if let RdfTerm::BlankNode(label) = q.predicate {
                            q.predicate = RdfTerm::iri("urn:diff:placeholder");
                            insert_generalized(
                                &mut ds,
                                to_rdf::quad::as_ox_quad(q).unwrap(),
                                &label,
                            );
                        } else {
                            ds.insert(&to_rdf::quad::as_ox_quad(q).unwrap());
                        }
                    }
                    ds.canonicalize(Unstable);
                    ds
                });
            (got, expected.as_deref().map(generalized_dataset))
        } else {
            (
                native(&text, &opts, &loader),
                expected
                    .as_deref()
                    .map(|s| nquads_to_canonical_dataset(s).unwrap()),
            )
        };
        let oracle = match want.as_ref() {
            Some(ds) => Oracle::Dataset(ds),
            None if e.types.iter().any(|t| t.ends_with(":PositiveSyntaxTest")) => {
                Oracle::PositiveSyntax
            }
            None => panic!("{} missing expectation", e.id),
        };
        report.record(&e.id, got, ox, oracle);
    }
    report
}

// oxrdf predicates are IRIs. Reify each generalized statement in its own graph
// so predicate blanks share the same canonicalization as subjects and objects.
fn insert_generalized(ds: &mut Dataset, q: oxrdf::Quad, label: &str) {
    use oxrdf::{BlankNode, NamedNode, Quad};
    let node = BlankNode::default();
    for (role, term) in [
        ("urn:diff:subject", q.subject.into()),
        ("urn:diff:predicate", BlankNode::new(label).unwrap().into()),
        ("urn:diff:object", q.object),
    ] {
        ds.insert(&Quad::new(
            node.clone(),
            NamedNode::new(role).unwrap(),
            term,
            q.graph_name.clone(),
        ));
    }
}

fn generalized_dataset(text: &str) -> Dataset {
    let mut ds = Dataset::new();
    for line in text
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
    {
        let (subject, rest) = line.split_once(char::is_whitespace).unwrap();
        let (predicate, rest) = rest.trim_start().split_once(char::is_whitespace).unwrap();
        if let Some(label) = predicate.strip_prefix("_:") {
            let nq = format!("{subject} <urn:diff:placeholder> {rest}");
            let quad = oxttl::NQuadsParser::new()
                .for_slice(nq.as_bytes())
                .next()
                .unwrap()
                .unwrap();
            insert_generalized(&mut ds, quad, label);
        } else {
            ds.insert(
                &oxttl::NQuadsParser::new()
                    .for_slice(line.as_bytes())
                    .next()
                    .unwrap()
                    .unwrap(),
            );
        }
    }
    ds.canonicalize(Unstable);
    ds
}

#[test]
#[should_panic(expected = "unclassified differences")]
fn rejects_unexplained_graph_disagreement() {
    let mut rows = Report::default();
    let a = nquads_to_canonical_dataset("<urn:s> <urn:p> _:a <urn:g> .").unwrap();
    let b = nquads_to_canonical_dataset("<urn:s> <urn:p> _:b <urn:g> .").unwrap();
    rows.record("relabeled", Ok(a.clone()), Ok(b), Oracle::None);
    assert_eq!(rows.same, 1);
    let c = nquads_to_canonical_dataset("<urn:s> <urn:p> _:a .").unwrap();
    rows.record("graph mismatch", Ok(a), Ok(c), Oracle::None);
    assert_eq!(rows.unclassified, ["graph mismatch"]);
    rows.finish("graphs");
}

#[test]
#[should_panic(expected = "neither reader matched the oracle: [\"#lost\", \"#eval\", \"#syntax\"]")]
fn agreement_cannot_override_a_positive_oracle() {
    let f = crate::earl_fixture::Fixture::new();
    f.write(
        "toRdf-manifest.jsonld",
        serde_json::json!({"sequence":[
            {"@id":"#lost","input":"empty","expect":"wanted.nq"},
            {"@id":"#eval","input":"broken","expect":"wanted.nq"},
            {"@id":"#syntax","input":"broken","@type":"jld:PositiveSyntaxTest"}
        ]})
        .to_string(),
    );
    f.write("empty", "[]");
    f.write("broken", "{");
    f.write("wanted.nq", "<urn:s> <urn:p> <urn:o> .");
    let mut rows = positives(f.root());
    rows.record("unjudged", Err("a".into()), Err("b".into()), Oracle::None);
    assert_eq!((rows.same, rows.rejected), (0, 1));
    rows.finish("synthetic");
}

#[test]
fn positive_tordf_differential() {
    let root = suite_root();
    if !root.exists() && std::env::var_os("SPARQ_JSONLD_ROOT").is_none() {
        eprintln!("SKIP: fetch the pinned json-ld-api suite to run the positive differential");
        return;
    }
    positives(&root).finish("toRdf");
}

#[test]
fn manifest_covers_legacy_generalized_syntax_and_option_cases() {
    let f = crate::earl_fixture::Fixture::new();
    f.write("toRdf-manifest.jsonld", serde_json::json!({"sequence":[
        {"@id":"#syntax","input":"syntax","@type":"jld:PositiveSyntaxTest"},
        {"@id":"#legacy","input":"blank","expect":"blank.nq","requires":"GeneralizedRdf","option":{"specVersion":"json-ld-1.0"}},
        {"@id":"#context","input":"compact","expect":"value.nq","option":{"expandContext":"context"}},
        {"@id":"#negative","input":"absent","@type":"jld:NegativeEvaluationTest"}
    ]}).to_string());
    f.write("syntax", "[]");
    f.write("blank", r#"{"@id":"_:a","_:a":{"@id":"_:b"}}"#);
    f.write("blank.nq", "_:x _:x _:y .");
    f.write("compact", r#"{"@id":"urn:s","p":"ok"}"#);
    f.write("context", r#"{"@context":{"p":"urn:p"}}"#);
    f.write("value.nq", r#"<urn:s> <urn:p> "ok" ."#);
    let rows = positives(f.root());
    rows.finish("synthetic");
    assert_eq!(rows.total, 3);
    assert_eq!(rows.same, 1);
    assert_eq!(
        rows.differences,
        [
            ("#legacy".into(), Verdict::NativeRight),
            ("#context".into(), Verdict::NativeRight)
        ]
    );
    assert_ne!(
        generalized_dataset("_:a _:a _:b ."),
        generalized_dataset("_:a _:b _:b .")
    );
}

#[test]
fn rdf12_direction_is_preserved_only_by_current_ingest() {
    let mut rows = Report::default();
    for dir in ["rtl", "ltr"] {
        let doc = format!(
            r#"{{"@id":"urn:s","urn:p":{{"@value":"v","@language":"en","@direction":"{dir}"}}}}"#
        );
        let expected = format!(r#"<urn:s> <urn:p> "v"@en--{dir} ."#);
        rows.record(
            dir,
            native(&doc, &JsonLdOptions::default(), &NoopLoader),
            jsonld_to_canonical_dataset(&doc, "urn:base"),
            Oracle::Dataset(&nquads_to_canonical_dataset(&expected).unwrap()),
        );
    }
    assert_eq!(
        rows.differences,
        [
            ("rtl".into(), Verdict::OxjsonldRight),
            ("ltr".into(), Verdict::OxjsonldRight)
        ]
    );
}
