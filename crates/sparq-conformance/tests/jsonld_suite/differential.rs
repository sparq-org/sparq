//! Non-EARL comparison. Disagreement needs evidence before either parser gets credit.
use super::{common::*, remote::ManifestLoader, to_rdf};
use oxrdf::{dataset::CanonicalizationAlgorithm::Unstable, Dataset};
use sparq_jsonld::{
    quads::to_quads, to_rdf::ToRdfLimits, DocumentLoader, Json, JsonLdOptions, NoopLoader,
};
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
    native_dataset(&input, options, loader).map_err(|e| e.to_string())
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
                                as_ox_quad(q).unwrap(),
                                &label,
                            );
                        } else {
                            ds.insert(&as_ox_quad(q).unwrap());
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
        // Compare the shipping interface under the same base and deny-all loader.
        // Manifest-only options (e.g. generalized RDF) belong to the oracle below.
        let quads = checked(&text, Some(&doc_base(&e)), &NoopLoader);
        match e.id.as_str() {
            // JSON-LD API §5.2, RFC 3986 §5.2: remove dot segments when resolving paths.
            // §5.1: the type map key supplies the scoped context in c013.
            // §§8.2–8.3: a malformed list item omits rdf:first but keeps the cell in li12.
            "#t0122" | "#t0123" | "#te062" | "#te091" | "#tc013" | "#tli12" => {
                assert_eq!(quads.as_ref().unwrap(), want.as_ref().unwrap(), "{}", e.id);
                if e.id == "#tli12" {
                    assert!(ox.as_ref().unwrap_err().starts_with("Invalid @base"));
                } else {
                    assert_ne!(quads.as_ref().unwrap(), ox.as_ref().unwrap(), "{}", e.id);
                }
            }
            // §4.2: the expanded term definition lacks @prefix. This 1.0 fixture
            // expects prefix expansion, but in 1.1 xsd:date is already an IRI.
            "#te014" => {
                let nq = expected
                    .as_ref()
                    .unwrap()
                    .replace("<http://www.w3.org/2001/XMLSchema#date>", "<xsd:date>");
                assert_eq!(quads.unwrap(), nquads_to_canonical_dataset(&nq).unwrap());
                assert_eq!(ox.as_ref().unwrap(), want.as_ref().unwrap());
            }
            _ => parity(&e.id, &quads, &ox),
        }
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
fn checked_quads_preserve_rdf12_direction() {
    let mut rows = Report::default();
    for dir in ["rtl", "ltr"] {
        let doc = format!(
            r#"{{"@id":"urn:s","urn:p":{{"@value":"v","@language":"en","@direction":"{dir}"}}}}"#
        );
        let expected = format!(r#"<urn:s> <urn:p> "v"@en--{dir} ."#);
        let ox = jsonld_to_canonical_dataset(&doc, "urn:base");
        let quads = checked(&doc, Some("urn:base"), &NoopLoader);
        assert_eq!(quads, ox);
        rows.record(
            dir,
            native(&doc, &JsonLdOptions::default(), &NoopLoader),
            ox,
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

fn checked(text: &str, base: Option<&str>, loader: &dyn DocumentLoader) -> Outcome {
    to_quads(text, base, loader, ToRdfLimits::for_input_len(text.len()))
        .map(|quads| {
            let mut ds = Dataset::from_iter(quads);
            ds.canonicalize(Unstable);
            ds
        })
        .map_err(|e| e.to_string())
}

fn parity(id: &str, quads: &Outcome, ox: &Outcome) {
    // Syntax errors need not have the same wording.
    if !(quads.is_err() && ox.is_err()) {
        assert_eq!(quads, ox, "{id}");
    }
}

#[test]
fn repeated_values_preserve_the_dataset() {
    // JSON-LD API §7.2 merges identical values within one property.
    // Separate top-level nodes can still emit the same statement twice.
    let text = r#"[{"@id":"urn:s","urn:p":["a","a","b","a"]},{"@id":"urn:s","urn:p":"a"}]"#;
    let ox = oxjsonld::JsonLdParser::new()
        .for_slice(text)
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let quads = to_quads(text, None, &NoopLoader, ToRdfLimits::default()).unwrap();
    let values = |rows: &[oxrdf::Quad]| {
        rows.iter()
            .map(|q| q.object.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        values(&ox),
        [r#""a""#, r#""a""#, r#""b""#, r#""a""#, r#""a""#]
    );
    assert_eq!(values(&quads), [r#""a""#, r#""b""#, r#""a""#]);
    assert_eq!(Dataset::from_iter(ox), Dataset::from_iter(quads));
}

#[test]
fn number_spellings_in_canonical_nquads() {
    // JSON-LD API §§8.2, 8.6: integer below 10^21, double mantissas
    // rounded to 15 fractional digits. The reference preserves decimal digits.
    for (number, coercion, old, new) in [
        ("1.0", None, "1 integer", "1 integer"),
        ("1e3", None, "1000 integer", "1000 integer"),
        ("1E21", None, "1.0E21 double", "1.0E21 double"),
        (
            "1e20",
            None,
            "1.0E20 double",
            "100000000000000000000 integer",
        ),
        (
            "1e20",
            Some("decimal"),
            "1.0E20 decimal",
            "100000000000000000000 decimal",
        ),
        ("0.1", None, "1.0E-1 double", "1.0E-1 double"),
        ("8.2", None, "8.2E0 double", "8.199999999999999E0 double"),
        (
            "9.95",
            Some("decimal"),
            "9.95E0 decimal",
            "9.949999999999999E0 decimal",
        ),
        ("1e23", None, "1.0E23 double", "9.999999999999999E22 double"),
        ("-0.0", None, "0 integer", "0 integer"),
        ("-0.0", Some("double"), "0.0E0 double", "0.0E0 double"),
        (
            "1.2345678901234567",
            None,
            "1.2345678901234567E0 double",
            "1.234567890123457E0 double",
        ),
        (
            "1.2345678901234567",
            Some("decimal"),
            "1.2345678901234567E0 decimal",
            "1.234567890123457E0 decimal",
        ),
        (
            "9007199254740993",
            None,
            "9007199254740993 integer",
            "9007199254740993 integer",
        ),
        (
            "9007199254740993.0",
            None,
            "9007199254740993 integer",
            "9007199254740992 integer",
        ),
        (
            "9007199254740993",
            Some("double"),
            "9.007199254740993E15 double",
            "9.007199254740992E15 double",
        ),
        (
            "999999999999999999999",
            None,
            "9.99999999999999999999E20 double",
            "999999999999999999999 integer",
        ),
        (
            "999999999999999999999",
            Some("double"),
            "9.99999999999999999999E20 double",
            "1.0E21 double",
        ),
    ] {
        const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
        let expected = |item: &str| {
            let (value, datatype) = item.split_once(' ').unwrap();
            format!("<urn:s> <urn:p> \"{value}\"^^<{XSD}{datatype}> .\n")
        };
        let value = match coercion {
            None => number.to_string(),
            Some(dt) => format!(r#"{{"@value":{number},"@type":"{XSD}{dt}"}}"#),
        };
        let doc = format!(r#"{{"@id":"urn:s","urn:p":{value}}}"#);
        let ox = oxjsonld::JsonLdParser::new()
            .for_slice(doc.as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let quads = to_quads(
            &doc,
            None,
            &NoopLoader,
            ToRdfLimits::for_input_len(doc.len()),
        )
        .unwrap();
        assert_eq!(
            sparq_canon::canonicalize_quads(&ox).unwrap(),
            expected(old),
            "{doc}"
        );
        assert_eq!(
            sparq_canon::canonicalize_quads(&quads).unwrap(),
            expected(new),
            "{doc}"
        );
    }
}

#[test]
fn invalid_blank_label_is_reissued() {
    // JSON-LD API §§7.2, 7.4: issue a legal identifier for each distinct blank node.
    let doc = r#"{"@id":"urn:s","urn:p":{"@id":"_:bad label"}}"#;
    let got = checked(doc, Some("urn:base"), &NoopLoader).unwrap();
    assert_eq!(
        got,
        nquads_to_canonical_dataset("<urn:s> <urn:p> _:x .").unwrap()
    );
    assert!(jsonld_to_canonical_dataset(doc, "urn:base")
        .unwrap()
        .is_empty());
}
