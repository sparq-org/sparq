use sparq_jsonld::from_rdf::RdfTerm;
use sparq_jsonld::to_rdf::to_rdf;
use sparq_jsonld::{Json, JsonLdOptions, NoopLoader, RdfDirection};

fn convert(text: &str) -> Vec<sparq_jsonld::from_rdf::RdfQuad> {
    to_rdf(
        &Json::parse(text).unwrap(),
        &JsonLdOptions::default(),
        &NoopLoader,
    )
    .unwrap()
}

#[test]
fn list_preserves_cell_for_invalid_resource() {
    let quads = convert(
        r#"{"@id":"https://ex/s","https://ex/p":{"@list":[{"@id":"relative"},{"@value":"v"}]}}"#,
    );
    assert_eq!(quads.len(), 4);
    let rest: Vec<_> = quads
        .iter()
        .filter(|q| q.predicate == RdfTerm::iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#rest"))
        .collect();
    assert_eq!(rest.len(), 2);
    assert_eq!(
        quads
            .iter()
            .filter(
                |q| q.predicate == RdfTerm::iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#first")
            )
            .count(),
        1
    );
}

#[test]
fn invalid_resources_datatypes_language_and_null_ids_are_omitted() {
    assert!(convert(r#"{"@id":"https://ex/s","https://ex/p":[{"@id":"@Ignore"},{"@value":"v","@language":"bad tag"}] }"#).is_empty());
    assert!(convert(r#"{"@id":"https://bad iri/s","https://ex/p":"v"}"#).is_empty());
}

#[test]
fn numbers_and_json_literals_use_canonical_forms() {
    let quads = convert(
        r#"{"@id":"https://ex/s","https://ex/p":[-0e0,9.9,1e21,{"@type":"@json","@value":{"z":[3,2,1],"a":1.0}}]}"#,
    );
    let objects: Vec<_> = quads.into_iter().map(|q| q.object).collect();
    assert!(objects.contains(&RdfTerm::typed_literal(
        "0",
        "http://www.w3.org/2001/XMLSchema#integer"
    )));
    assert!(objects.contains(&RdfTerm::typed_literal(
        "9.9E0",
        "http://www.w3.org/2001/XMLSchema#double"
    )));
    assert!(objects.contains(&RdfTerm::typed_literal(
        "1.0E21",
        "http://www.w3.org/2001/XMLSchema#double"
    )));
    assert!(objects.contains(&RdfTerm::typed_literal(
        r#"{"a":1,"z":[3,2,1]}"#,
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#JSON"
    )));
}

#[test]
fn direction_encodings_and_generalized_predicates_are_opt_in_options() {
    let input = Json::parse(r#"{"@id":"https://ex/s","https://ex/p":{"@value":"v","@language":"EN","@direction":"rtl"}}"#).unwrap();
    let mut options = JsonLdOptions::default();
    options.rdf_direction = RdfDirection::I18nDatatype;
    let quads = to_rdf(&input, &options, &NoopLoader).unwrap();
    assert_eq!(
        quads[0].object,
        RdfTerm::typed_literal("v", "https://www.w3.org/ns/i18n#en_rtl")
    );
    options.rdf_direction = RdfDirection::CompoundLiteral;
    let quads = to_rdf(&input, &options, &NoopLoader).unwrap();
    assert_eq!(quads.len(), 4);
    let input = Json::parse(r#"{"@id":"https://ex/s","_:predicate":"v"}"#).unwrap();
    assert!(to_rdf(&input, &options, &NoopLoader).unwrap().is_empty());
    options.produce_generalized_rdf = true;
    let quads = to_rdf(&input, &options, &NoopLoader).unwrap();
    assert_eq!(quads.len(), 1);
    assert!(matches!(quads[0].predicate, RdfTerm::BlankNode(_)));
}

#[test]
fn numeric_overflow_returns_an_error() {
    let input = Json::parse(r#"{"https://ex/p":1e999}"#).unwrap();
    let error = to_rdf(&input, &JsonLdOptions::default(), &NoopLoader).unwrap_err();
    assert_eq!(
        error.code(),
        sparq_jsonld::JsonLdErrorCode::InvalidValueObjectValue
    );
}

#[test]
fn generalized_predicate_shares_the_subject_blank_node_identifier() {
    let input = Json::parse(r#"{"@id":"_:p","_:p":"v"}"#).unwrap();
    let mut options = JsonLdOptions::default();
    options.produce_generalized_rdf = true;
    let quads = to_rdf(&input, &options, &NoopLoader).unwrap();
    assert_eq!(quads.len(), 1);
    assert!(matches!(quads[0].predicate, RdfTerm::BlankNode(_)));
    assert_eq!(quads[0].subject, quads[0].predicate);
    assert_eq!(
        quads[0].object,
        RdfTerm::typed_literal("v", "http://www.w3.org/2001/XMLSchema#string")
    );

    let flattened = sparq_jsonld::flatten(&input, &options, &NoopLoader).unwrap();
    let Json::Arr(nodes) = flattened else {
        panic!("flattened array")
    };
    let id = nodes[0].get("@id").and_then(Json::as_str).unwrap();
    assert!(
        nodes[0].get(id).is_some(),
        "flattening must share the same relabeling"
    );
}

#[test]
fn generalized_reverse_predicate_shares_the_object_blank_node_identifier() {
    let input = Json::parse(r#"{"@id":"_:p","@reverse":{"_:p":{"@id":"_:o"}}}"#).unwrap();
    let mut options = JsonLdOptions::default();
    options.produce_generalized_rdf = true;
    let quads = to_rdf(&input, &options, &NoopLoader).unwrap();
    assert_eq!(quads.len(), 1);
    assert!(matches!(quads[0].predicate, RdfTerm::BlankNode(_)));
    assert_eq!(quads[0].object, quads[0].predicate);
    assert_ne!(quads[0].subject, quads[0].object);
    assert!(to_rdf(&input, &JsonLdOptions::default(), &NoopLoader)
        .unwrap()
        .is_empty());
}

mod limits {
    use super::*;
    use sparq_jsonld::to_rdf::{to_rdf_with_limits, ToRdfLimits};
    use sparq_jsonld::{DocumentLoader, JsonLdError, JsonLdErrorCode, RemoteDocument};

    fn limited(text: &str, limits: ToRdfLimits) -> Result<usize, JsonLdError> {
        to_rdf_with_limits(
            &Json::parse(text).unwrap(),
            &JsonLdOptions::default(),
            &NoopLoader,
            limits,
        )
        .map(|q| q.len())
    }

    fn overflow(err: JsonLdError, detail: &str) {
        assert_eq!(err.code(), JsonLdErrorCode::ContextOverflow);
        assert!(err.detail().unwrap().contains(detail), "{err}");
    }

    #[test]
    fn depth_checks_include_opaque_json_and_hand_built_input() {
        let text = r#"{"urn:p":{"@type":"@json","@value":[{}]}}"#;
        let mut limits = ToRdfLimits {
            max_depth: 4,
            ..Default::default()
        };
        assert_eq!(limited(text, limits).unwrap(), 1);
        limits.max_depth = 3;
        overflow(limited(text, limits).unwrap_err(), "depth");
        let deep = (0..65).fold(Json::obj(), |v, _| Json::Arr(vec![v]));
        overflow(
            to_rdf(&deep, &JsonLdOptions::default(), &NoopLoader).unwrap_err(),
            "depth",
        );
    }

    #[test]
    fn default_limit_allows_the_last_nested_object() {
        let mut doc = r#"{"urn:p":true}"#.to_owned();
        for _ in 1..64 {
            doc = format!(r#"{{"urn:p":{doc}}}"#);
        }
        assert_eq!(convert(&doc).len(), 64);
        let over = format!(r#"{{"urn:p":{doc}}}"#);
        overflow(limited(&over, ToRdfLimits::default()).unwrap_err(), "depth");
    }

    #[test]
    fn a_warm_context_and_discarded_definitions_still_cost_work() {
        let doc = r#"{"@context":[{"old":"urn:old"},null,{"p":"urn:p"}],"p":1}"#;
        assert_eq!(convert(doc).len(), 1);
        let limits = ToRdfLimits {
            max_context_work: 2,
            ..Default::default()
        };
        overflow(limited(doc, limits).unwrap_err(), "work budget");
        let cold = r#"{"@context":{"q":{"@id":"urn:q","@context":{"v":"urn:v"}}},"q":{"v":0}}"#;
        overflow(limited(cold, limits).unwrap_err(), "work budget");
        assert_eq!(convert(cold).len(), 2);
    }

    #[test]
    fn input_and_expansion_and_terms_are_separately_bounded() {
        let limits = ToRdfLimits {
            max_bytes: 128,
            ..Default::default()
        };
        // Unknown properties are dropped by expansion, but still cost input bytes.
        let ignored = format!(r#"{{"ignored":"{}"}}"#, "a".repeat(128));
        overflow(limited(&ignored, limits).unwrap_err(), "size");
        let expanded = format!(
            r#"{{"@context":{{"@vocab":"urn:{}"}},"a":1,"b":2,"c":3}}"#,
            "a".repeat(48)
        );
        overflow(limited(&expanded, limits).unwrap_err(), "size");
        // Expansion fits. Repeating the subject and predicate in RDF does not.
        overflow(
            limited(r#"{"@id":"urn:s","urn:p":[1,2,3]}"#, limits).unwrap_err(),
            "size",
        );
        assert_eq!(limited(r#"{"@id":"urn:s","urn:p":1}"#, limits).unwrap(), 1);
    }

    #[test]
    fn list_and_compound_quads_count_towards_the_same_limit() {
        let list = r#"{"urn:p":{"@list":[1,2]}}"#;
        let mut limits = ToRdfLimits {
            max_quads: 5,
            ..Default::default()
        };
        assert_eq!(limited(list, limits).unwrap(), 5);
        for n in [0, 1, 3, 4] {
            limits.max_quads = n;
            overflow(limited(list, limits).unwrap_err(), "quad");
        }
        let mut opts = JsonLdOptions::default();
        opts.rdf_direction = RdfDirection::CompoundLiteral;
        let doc =
            Json::parse(r#"{"urn:p":{"@value":"v","@language":"en","@direction":"rtl"}}"#).unwrap();
        limits.max_quads = 2;
        overflow(
            to_rdf_with_limits(&doc, &opts, &NoopLoader, limits).unwrap_err(),
            "quad",
        );
        assert_eq!(to_rdf(&doc, &opts, &NoopLoader).unwrap().len(), 4);
    }

    struct Local;
    impl DocumentLoader for Local {
        fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
            let text = match url {
                "urn:root" => r#"{"@context":"urn:c","p":"ok"}"#,
                "urn:c" => r#"{"@context":{"p":"urn:p"}}"#,
                _ => unreachable!(),
            };
            Ok(RemoteDocument::new(text, url))
        }
    }

    #[test]
    fn scoped_remote_contexts_keep_the_limit_diagnostic() {
        let doc = Json::parse(r#"{"@context":{"p":{"@id":"urn:p","@context":"urn:c"}}}"#).unwrap();
        let limits = ToRdfLimits {
            max_bytes: 48,
            ..Default::default()
        };
        let opts = JsonLdOptions::default();
        overflow(
            to_rdf_with_limits(&doc, &opts, &Local, limits).unwrap_err(),
            "size limit",
        );
        assert!(to_rdf(&doc, &opts, &Local).is_ok());
    }

    #[test]
    fn remote_contexts_share_the_document_budget() {
        let input = Json::Str("urn:root".into());
        let mut opts = JsonLdOptions::default();
        let call = |opts: &JsonLdOptions, limits| to_rdf_with_limits(&input, opts, &Local, limits);
        let mut limits = ToRdfLimits {
            max_bytes: 55,
            ..Default::default()
        };
        overflow(call(&opts, limits).unwrap_err(), "size limit");
        limits.max_bytes = 128;
        assert_eq!(call(&opts, limits).unwrap().len(), 1);
        limits.max_depth = 1;
        overflow(call(&opts, limits).unwrap_err(), "depth limit");
        opts.expand_context = Some(Json::parse(r#"{"@context":{"a":"urn:a"}}"#).unwrap());
        overflow(call(&opts, limits).unwrap_err(), "depth");
    }
}
