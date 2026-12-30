//! sq-oy1f.40 — the W3C JSON-LD 1.1 `toRdf` lane runner (split out of the
//! former monolithic `tests/jsonld_suite.rs`).
//!
//! Entries run through native sparq-jsonld conversion, with canonical RDF dataset
//! comparison, exact negative codes, and positive syntax acceptance. Each entry must also
//! load into a sparq-core Graph just as the processor converts it without options, so the
//! count describes what sparq loads and not only a library call.

use super::common::*;
use oxrdf::dataset::CanonicalizationAlgorithm::Unstable;
use sparq_core::Graph;
use sparq_jsonld::{Json, JsonLdError, JsonLdErrorCode, JsonLdOptions, NoopLoader, ProcessingMode};
use std::path::Path;

/// Run the toRdf category. Returns the scoreboard.
pub fn run_tordf(root: &Path) -> Score {
    let mut s = Score::default();
    let entries = match read_manifest(root, "toRdf") {
        Ok(e) => e,
        Err(why) => {
            s.fail("toRdf-manifest", why);
            return s;
        }
    };
    for e in &entries {
        // These legacy generalized-RDF fixtures have no oxrdf dataset representation.
        if e.requires.as_deref() == Some("GeneralizedRdf") {
            s.skip();
            continue;
        }
        match check(root, e) {
            Ok(()) => s.pass(&e.id),
            Err(why) => s.fail(&e.id, why),
        }
    }
    s
}

fn check(root: &Path, e: &Entry) -> Result<(), String> {
    let text = std::fs::read_to_string(root.join(&e.input)).map_err(|e| format!("read input: {e}"))?;
    let options = native_options(root, e)?;
    let loader = super::remote::ManifestLoader::new(root, e);
    let input = Json::parse(&text).map_err(|e| {
        JsonLdError::with_detail(JsonLdErrorCode::LoadingDocumentFailed, e.to_string())
    });
    loads_alike(&text, &input, &doc_base(e))?;
    let outcome = input.and_then(|input| native_dataset(&input, &options, &loader));
    if e.is_negative {
        let want = e.expect_error_code.as_deref().unwrap_or("");
        return match outcome {
            Err(error) if error.code().as_str() == want => Ok(()),
            other => Err(format!("expected {want}, got {other:?}")),
        };
    }
    let got = outcome.map_err(|why| format!("parse: {why}"))?;
    let Some(expect) = &e.expect else {
        return match e.types.iter().any(|kind| kind.ends_with(":PositiveSyntaxTest")) {
            true => Ok(()),
            false => Err("positive evaluation has no expected output".into()),
        };
    };
    let want = std::fs::read_to_string(root.join(expect)).map_err(|e| format!("read expect: {e}"))?;
    let want = nquads_to_canonical_dataset(&want).map_err(|why| format!("parse expect: {why}"))?;
    match got == want {
        true => Ok(()),
        false => Err(format!("RDF mismatch ({} vs {} quads)", got.len(), want.len())),
    }
}

/// The shipping loader takes a document and its base only, and refuses remote contexts. So must
/// the processor's side of this comparison, whatever options the entry has.
fn loads_alike(text: &str, input: &Result<Json, JsonLdError>, base: &str) -> Result<(), String> {
    let mut options = JsonLdOptions::default();
    options.base = Some(base.into());
    let processor = input
        .clone()
        .and_then(|input| native_dataset(&input, &options, &NoopLoader));
    match (Graph::load_dataset_with_base(text, "jsonld", base), processor) {
        (Err(got), Err(want)) if got.contains(want.code().as_str()) => Ok(()),
        (Ok(graph), Ok(want)) if graph_dataset(&graph) == want => Ok(()),
        (graph, want) => Err(format!(
            "Graph differs from the processor: {:?} vs {want:?}",
            graph.map(|graph| graph_dataset(&graph))
        )),
    }
}

/// A loaded graph as a canonical dataset. RDF 1.2 base directions are left out, because the
/// processor's own RDF model has none.
fn graph_dataset(graph: &Graph) -> oxrdf::Dataset {
    use oxrdf::{GraphName, Literal, NamedOrBlankNode, Quad, Term};
    let node = |term| match term {
        Term::NamedNode(n) => NamedOrBlankNode::from(n),
        Term::BlankNode(b) => b.into(),
        other => panic!("{other} is no node"),
    };
    let mut dataset = oxrdf::Dataset::new();
    let mut add = |name: GraphName, graph: &Graph| {
        for [s, p, o] in graph.iter_ids() {
            let Term::NamedNode(p) = graph.dict().term(p) else {
                panic!("the predicate is an IRI")
            };
            let mut o = graph.dict().term(o);
            if let Term::Literal(literal) = &o {
                if literal.direction().is_some() {
                    let language = literal.language().unwrap();
                    o = Literal::new_language_tagged_literal(literal.value(), language)
                        .unwrap()
                        .into();
                }
            }
            dataset.insert(&Quad::new(node(graph.dict().term(s)), p, o, name.clone()));
        }
    };
    add(GraphName::DefaultGraph, graph);
    for (name, graph) in graph.named() {
        add(node(name.clone()).into(), graph);
    }
    dataset.canonicalize(Unstable);
    dataset
}

pub(super) fn native_options(
    root: &Path,
    e: &Entry,
) -> Result<sparq_jsonld::JsonLdOptions, String> {
    let mut options = sparq_jsonld::JsonLdOptions::default();
    options.base = Some(doc_base(e));
    if [&e.processing_mode, &e.spec_version].contains(&&Some("json-ld-1.0".into())) {
        options.processing_mode = ProcessingMode::JsonLd10;
    }
    options.rdf_direction = match e
        .options
        .get("rdfDirection")
        .and_then(serde_json::Value::as_str)
    {
        Some("i18n-datatype") => sparq_jsonld::RdfDirection::I18nDatatype,
        Some("compound-literal") => sparq_jsonld::RdfDirection::CompoundLiteral,
        _ => sparq_jsonld::RdfDirection::None,
    };
    if let Some(context) = &e.expand_context_path {
        let text = std::fs::read_to_string(root.join(context))
            .map_err(|e| format!("expandContext: {e}"))?;
        options.expand_context =
            Some(sparq_jsonld::Json::parse(&text).map_err(|e| format!("expandContext: {e}"))?);
    }
    Ok(options)
}


#[test]
fn every_kind_of_entry_gets_a_verdict() {
    let fixture = crate::earl_fixture::Fixture::new();
    fixture.write("empty.jsonld", "[]");
    fixture.write("empty.nq", "");
    fixture.write("invalid.jsonld", "{invalid");
    fixture.write("direction.jsonld", r#"{"@id":"https://example.test/s","https://example.test/p":{"@value":"v","@direction":"rtl"}}"#);
    fixture.write("direction.nq", "<https://example.test/s> <https://example.test/p> \"v\"^^<https://www.w3.org/ns/i18n#_rtl> .");
    fixture.write("toRdf-manifest.jsonld", serde_json::to_vec(&serde_json::json!({"sequence": [
        {"@id":"#ok", "input":"empty.jsonld", "expect":"empty.nq"},
        {"@id":"#syntax", "input":"empty.jsonld", "@type":"jld:PositiveSyntaxTest"},
        {"@id":"#negative", "input":"invalid.jsonld", "@type":"jld:NegativeEvaluationTest", "expectErrorCode":"loading document failed"},
        {"@id":"#generalized", "input":"empty.jsonld", "expect":"empty.nq", "requires":"GeneralizedRdf"},
        {"@id":"#missing", "input":"absent", "expect":"empty.nq"},
        {"@id":"#mismatch", "input":"empty.jsonld", "expect":"direction.nq"},
        {"@id":"#direction", "input":"direction.jsonld", "expect":"direction.nq", "option":{"rdfDirection":"i18n-datatype"}, "requires":"I18nDatatype"}
    ]})).unwrap());
    let score = run_tordf(fixture.root());
    assert_eq!((score.pass, score.fail, score.skip), (4, 2, 1));
    assert_eq!(
        score.passed,
        ["#direction", "#negative", "#ok", "#syntax"].map(str::to_owned).into()
    );
}

#[test]
fn a_loader_that_differs_from_the_processor_fails_the_entry() {
    let doc = r#"{"@id":"urn:g","@graph":{"@id":"urn:s","urn:p":[1,{"@value":"x","@language":"he","@direction":"rtl"}]}}"#;
    let other = r#"{"@id":"urn:s","urn:p":[1,{"@value":"x","@language":"he"}]}"#;
    assert_eq!(loads_alike(doc, &Ok(Json::parse(doc).unwrap()), "urn:b"), Ok(()));
    for (text, processed) in [(doc, other), (doc, "1"), ("1", doc)] {
        assert!(loads_alike(text, &Ok(Json::parse(processed).unwrap()), "urn:b").is_err());
    }
}
