use sparq_jsonld::from_rdf::RdfTerm;
use sparq_jsonld::to_rdf::{to_rdf, to_rdf_sink, to_rdf_sink_str, RdfSink, ToRdfLimits};
use sparq_jsonld::{DocumentLoader, Json, JsonLdError, JsonLdOptions, NoopLoader, RdfDirection};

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
    let zero = r#"{"@id":"https://ex/s","https://ex/p":{"@value":-0.0,"@type":"http://www.w3.org/2001/XMLSchema#double"}}"#;
    assert_eq!(
        convert(zero)[0].object,
        RdfTerm::typed_literal("0.0E0", "http://www.w3.org/2001/XMLSchema#double")
    );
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
fn integers_below_1e21_keep_every_digit() {
    for (number, lexical, datatype) in [
        ("9007199254740993", "9007199254740993", "integer"),
        ("-1050118621198921729", "-1050118621198921729", "integer"),
        ("999999999999999999999", "999999999999999999999", "integer"),
        ("1000000000000000000000", "1.0E21", "double"),
        ("1000000000000000000001", "1.0E21", "double"),
        ("-0", "0", "integer"),
        ("12.0", "12", "integer"),
        ("1e2", "100", "integer"),
    ] {
        let quads = convert(&format!(r#"{{"@id":"urn:s","urn:p":{number}}}"#));
        let datatype = format!("http://www.w3.org/2001/XMLSchema#{datatype}");
        let expected = RdfTerm::typed_literal(lexical, datatype.as_str());
        assert_eq!(quads[0].object, expected, "{number}");
    }
    let quads = convert(
        r#"{"@id":"urn:s","urn:p":{"@value":9007199254740993,"@type":"http://www.w3.org/2001/XMLSchema#double"}}"#,
    );
    let double = "http://www.w3.org/2001/XMLSchema#double";
    let expected = RdfTerm::typed_literal("9.007199254740992E15", double);
    assert_eq!(quads[0].object, expected);
}

#[test]
fn a_reverse_map_and_reverse_terms_mix_in_any_order() {
    let context = r#""@context":{"rv":{"@reverse":"urn:p"},"back":"@reverse"},"@id":"urn:s""#;
    let term = r#""rv":{"@id":"urn:a"}"#;
    let map = r#""@reverse":{"urn:p":{"@id":"urn:b"}}"#;
    for members in [[term, map], [map, term]] {
        let mut quads = record(&format!("{{{context},{}}}", members.join(",")));
        quads.sort();
        assert_eq!(
            quads,
            [
                "<urn:a> <urn:p> <urn:s> default",
                "<urn:b> <urn:p> <urn:s> default"
            ]
        );
    }
    // Two maps still collide.
    let alias = r#""back":{"urn:q":{"@id":"urn:c"}}"#;
    let empty = r#""back":{}"#;
    for members in [
        [term, map, alias],
        [map, term, alias],
        [map, alias, term],
        [empty, map, term],
        [term, empty, map],
    ] {
        let doc = Json::parse(&format!("{{{context},{}}}", members.join(","))).unwrap();
        let error = to_rdf(&doc, &JsonLdOptions::default(), &NoopLoader).unwrap_err();
        assert_eq!(
            error.code(),
            sparq_jsonld::JsonLdErrorCode::CollidingKeywords
        );
    }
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
    use std::cell::Cell;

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
        // The largest depth that a caller can ask for.
        let limits = ToRdfLimits { max_depth: 128, ..ToRdfLimits::for_input_len(0) };
        let nested = |n: usize| format!("{}1{}", r#"{"urn:p":"#.repeat(n), "}".repeat(n));
        assert_eq!(limited(&nested(128), limits).unwrap(), 128);
        overflow(limited(&nested(129), limits).unwrap_err(), "depth");
    }

    #[test]
    fn a_warm_context_and_discarded_definitions_still_cost_work() {
        let doc = r#"{"@context":[{"old":"urn:old"},null,{"p":"urn:p"}],"p":1}"#;
        assert_eq!(convert(doc).len(), 1);
        let limits = ToRdfLimits {
            max_context_work: 8,
            ..Default::default()
        };
        overflow(limited(doc, limits).unwrap_err(), "work budget");
        let cold = r#"{"@context":{"q":{"@id":"urn:q","@context":{"v":"urn:v"}}},"q":{"v":0}}"#;
        overflow(limited(cold, limits).unwrap_err(), "work budget");
        assert_eq!(convert(cold).len(), 2);
    }

    #[test]
    fn a_limit_is_reported_before_what_is_wrong_further_on() {
        let run = |text: &str, max_context_work: usize| {
            let limits = ToRdfLimits { max_context_work, ..Default::default() };
            to_rdf_sink_str(text, &JsonLdOptions::default(), &NoopLoader, limits, &mut Recorder::default()).unwrap_err()
        };
        let text = r#"[{"@context":{"p":"urn:p","q":"urn:q"},"p":1},{"#;
        overflow(run(text, 4), "work budget");
        assert_eq!(run(text, 1 << 20).code(), JsonLdErrorCode::LoadingDocumentFailed);
        // An error in the meaning of an item gives way to one in the text.
        let text = r#"[{"@context":{"p":5},"p":1},{"#;
        assert_eq!(run(text, 1 << 20).code(), JsonLdErrorCode::LoadingDocumentFailed);
    }

    #[test]
    fn a_language_counts_with_the_text() {
        let doc = format!(r#"{{"@id":"urn:s","urn:p":{{"@value":"{}","@language":"en"}}}}"#, "a".repeat(200));
        let limits = |max_bytes| ToRdfLimits { max_bytes, ..Default::default() };
        assert_eq!(limited(&doc, limits(300)).unwrap(), 1);
        overflow(limited(&doc, limits(210)).unwrap_err(), "size");
    }

    #[test]
    fn a_context_that_is_not_json_is_no_matter_of_the_limits() {
        struct Broken;
        impl DocumentLoader for Broken {
            fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
                Ok(RemoteDocument::new("{", url))
            }
        }
        let doc = Json::parse(r#"{"@context":"urn:context","p":1}"#).unwrap();
        let error = to_rdf(&doc, &JsonLdOptions::default(), &Broken).unwrap_err();
        assert_eq!(error.code(), JsonLdErrorCode::InvalidRemoteContext);
    }

    #[test]
    fn a_context_does_not_depend_on_the_entry_depth() {
        let mut terms: Vec<_> = (0..89)
            .map(|i| (format!("t{i}"), Json::Str(format!("t{}", i + 1))))
            .collect();
        terms.push(("t89".into(), Json::Str("urn:property".into())));
        let doc = Json::Obj(vec![
            ("@context".into(), Json::Obj(terms)),
            ("t0".into(), Json::Str("ok".into())),
        ]);
        let nested = (0..48).fold(doc.clone(), |v, _| Json::Arr(vec![v]));
        let limits = ToRdfLimits {
            max_context_work: 2048,
            ..Default::default()
        };
        let call = |input: &Json| {
            to_rdf_with_limits(input, &JsonLdOptions::default(), &NoopLoader, limits)
        };
        // A context may recurse as far in a nested node as in the outermost one, whether an
        // earlier conversion has kept it or not.
        assert_eq!(call(&nested).unwrap().len(), 1);
        assert_eq!(call(&doc).unwrap().len(), 1);
        assert_eq!(call(&nested).unwrap().len(), 1);
    }

    #[test]
    fn input_and_expansion_and_terms_are_separately_bounded() {
        let mut opts = JsonLdOptions::default();
        opts.base = Some("urn:base".into());
        let empty = Json::Arr(vec![]);
        let mut limits = ToRdfLimits {
            max_bytes: 8,
            ..Default::default()
        };
        overflow(
            to_rdf_with_limits(&empty, &opts, &NoopLoader, limits).unwrap_err(),
            "size",
        );
        limits.max_bytes = 9;
        assert!(to_rdf_with_limits(&empty, &opts, &NoopLoader, limits)
            .unwrap()
            .is_empty());

        // The graph name and the literal's lexical form both count as RDF text.
        let named = r#"{"@id":"urn:g","@graph":[{"@id":"urn:s","urn:p":"hello"}]}"#;
        limits.max_bytes = 58;
        overflow(limited(named, limits).unwrap_err(), "size");
        limits.max_bytes = 59;
        assert_eq!(limited(named, limits).unwrap(), 1);

        limits.max_bytes = 128;
        // Unknown properties are dropped by expansion, but still cost input bytes.
        let ignored = format!(r#"{{"ignored":"{}"}}"#, "a".repeat(128));
        overflow(limited(&ignored, limits).unwrap_err(), "size");
        let expanded = format!(
            r#"{{"@context":{{"@vocab":"urn:{}"}},"a":1,"b":2,"c":3}}"#,
            "a".repeat(48)
        );
        overflow(limited(&expanded, limits).unwrap_err(), "size");
        let dropped = format!(
            r#"{{"@context":{{"@vocab":"urn:{}"}},"a":null,"b":null,"c":null}}"#,
            "a".repeat(48)
        );
        assert_eq!(limited(&dropped, limits).unwrap(), 0);
        // Expansion fits. Repeating the subject and predicate in RDF does not.
        overflow(
            limited(r#"{"@id":"urn:s","urn:p":[1,2,3]}"#, limits).unwrap_err(),
            "size",
        );
        assert_eq!(limited(r#"{"@id":"urn:s","urn:p":1}"#, limits).unwrap(), 1);
    }

    #[test]
    fn merged_properties_charge_the_expanded_name_once() {
        let doc = format!(
            r#"{{"@context":{{"@vocab":"urn:{}"}},"a":[],"@nest":[{{"a":[]}},{{"a":[]}}]}}"#,
            "a".repeat(48)
        );
        let mut limits = ToRdfLimits {
            max_bytes: 128,
            ..Default::default()
        };
        assert_eq!(limited(&doc, limits).unwrap(), 0);
        let reverse = format!(
            r#"{{"@context":{{"@vocab":"urn:{}","r":{{"@reverse":"a"}}}},
                 "a":{{"@id":"urn:s"}},"@reverse":{{"r":{{"@id":"urn:s"}}}}}}"#,
            "x".repeat(80)
        );
        limits.max_bytes = 160;
        assert_eq!(limited(&reverse, limits).unwrap(), 1);
        let empty_reverse = format!(
            r#"{{"@context":{{"@vocab":"urn:{}","r":{{"@reverse":"a"}}}},
                 "@reverse":{{"a":[],"b":[],"c":[]}},"r":[{{"@id":"urn:s"}},{{"@id":"urn:s"}}]}}"#,
            "x".repeat(64)
        );
        assert_eq!(limited(&empty_reverse, limits).unwrap(), 1);
    }

    #[test]
    fn dropped_node_references_do_not_spend_expanded_bytes() {
        let doc = Json::parse(r#"[{"@id":"a"},{"@id":"b"},{"@id":"c"}]"#).unwrap();
        let mut opts = JsonLdOptions::default();
        opts.base = Some(format!("https://example.org/{}/", "x".repeat(48)));
        let limits = ToRdfLimits {
            max_bytes: 128,
            ..Default::default()
        };
        assert!(to_rdf_with_limits(&doc, &opts, &NoopLoader, limits)
            .unwrap()
            .is_empty());
        // An invalid value object is an error, not a matter of the limit, in either key order.
        let limits = ToRdfLimits { max_bytes: 100, ..limits };
        for value in [r#"{"@id":"a","@value":"x"}"#, r#"{"@value":"x","@id":"b"}"#] {
            let error = to_rdf_with_limits(&Json::parse(value).unwrap(), &opts, &NoopLoader, limits).unwrap_err();
            assert_eq!(error.code(), JsonLdErrorCode::InvalidValueObject, "{value}");
        }
    }

    #[test]
    fn dropped_value_objects_do_not_charge_their_datatypes() {
        let doc = format!(
            r#"{{"@context":{{"@vocab":"urn:{}","v":"@value"}},
                "urn:p":[{{"@type":"a","@value":null}},{{"@value":null,"@type":"b"}},
                         {{"@type":["c","d","e"],"v":null}}]}}"#,
            "x".repeat(80)
        );
        let limits = ToRdfLimits {
            max_bytes: 200,
            ..Default::default()
        };
        assert_eq!(limited(&doc, limits).unwrap(), 0);
        let invalid = doc.replace(r#""e""#, "1");
        assert_eq!(
            limited(&invalid, limits).unwrap_err().code(),
            JsonLdErrorCode::InvalidTypeValue
        );
    }

    #[test]
    fn expanded_payload_has_its_own_exact_boundary() {
        // Input costs 35 units. Expansion wraps every number in a value object,
        // but node-map deduplication leaves only one RDF statement.
        let doc = r#"{"urn:p":[1,1,1,1,1,1,1,1,1,1,1,1,1,1]}"#;
        let mut limits = ToRdfLimits {
            max_bytes: 133,
            ..Default::default()
        };
        assert_eq!(
            limited(doc, limits).unwrap_err(),
            JsonLdError::with_detail(
                JsonLdErrorCode::ContextOverflow,
                "toRdf size limit exceeded"
            )
        );
        limits.max_bytes = 134;
        assert_eq!(limited(doc, limits).unwrap(), 1);
        let graph = format!(r#"{{"@graph":[{doc}]}}"#);
        assert_eq!(limited(&graph, limits).unwrap(), 1);
        let set = format!(r#"{{"@set":{graph}}}"#);
        assert_eq!(limited(&set, limits).unwrap(), 1);
    }

    const LOAD_PROPERTY: &str = r#""urn:z":{"@context":"urn:c"}"#;

    fn stops_before_next_property(fields: &str, max_bytes: usize) {
        stops_before_load(
            &format!("{{{fields},{LOAD_PROPERTY}}}"),
            &JsonLdOptions::default(),
            max_bytes,
            ToRdfLimits::default().max_bytes,
        );
    }

    fn stops_before_load(text: &str, opts: &JsonLdOptions, max_bytes: usize, full_size: usize) {
        struct Counter(Cell<usize>);
        impl DocumentLoader for Counter {
            fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
                if url == "urn:map" {
                    return Ok(RemoteDocument::new(r#"{"@context":{"p":"urn:p"}}"#, url));
                }
                assert_eq!(url, "urn:c");
                self.0.set(self.0.get() + 1);
                Ok(RemoteDocument::new(r#"{"@context":{}}"#, url))
            }
        }

        let doc = Json::parse(text).unwrap();
        let loader = Counter(Cell::new(0));
        let mut limits = ToRdfLimits {
            max_bytes,
            ..Default::default()
        };
        let err = to_rdf_with_limits(&doc, opts, &loader, limits).unwrap_err();
        assert_eq!(loader.0.get(), 0, "{text}: {err}");
        overflow(err, "toRdf size limit exceeded");
        limits.max_bytes = full_size;
        assert!(!to_rdf_with_limits(&doc, opts, &loader, limits)
            .unwrap()
            .is_empty());
        assert_eq!(loader.0.get(), 1);
        assert_eq!(
            to_rdf(&doc, opts, &NoopLoader).unwrap_err().code(),
            JsonLdErrorCode::LoadingRemoteContextFailed
        );
    }

    #[test]
    fn loader_restores_the_partly_spent_expansion_budget() {
        // Each array fits by itself. The second depends on the loaded mapping.
        stops_before_next_property(
            r#""urn:a":[1,2,3,4,5,6,7,8,9,0],
               "urn:b":{"@context":"urn:map","p":[1,2,3,4,5,6,7,8,9,0]}"#,
            160,
        );
    }

    #[test]
    fn container_maps_stop_before_the_next_property() {
        let objects = "{},{},{},{},{},{}";
        let long = format!("urn:{}", "x".repeat(44));
        let long_property = format!(r#""@index","@index":"{long}""#);
        for (container, key, items) in [
            (r#""@index""#, long.as_str(), objects),
            (r#""@index""#, &long[..18], objects),
            (r#"["@graph","@index"]"#, &long[..10], objects),
            (r#""@id""#, &long, objects),
            (r#""@type""#, &long, objects),
            (r#""@index","@index":"urn:key""#, &long, objects),
            (&long_property, "k", objects),
            (r#""@language""#, &long, r#""a","b","c","d","e","f""#),
        ] {
            stops_before_next_property(
                &format!(
                    r#""@context":{{"p":{{"@id":"urn:p","@container":{container}}}}},
                        "p":{{"{key}":[{items}]}}"#
                ),
                160,
            );
        }
    }

    #[test]
    fn explicit_values_stop_before_the_next_property() {
        stops_before_next_property(
            r#""@context":{"name":"urn:name","v":"@value","l":"@language"},
               "name":[{"v":"Alice","l":"en"},{"v":"Alice","l":"de"},
                       {"v":"Alice","l":"fr"},{"v":"Alice","l":"it"},
                       {"v":"Alice","l":"es"},{"v":"Alice","l":"nl"},
                       {"v":"Alice","l":"pt"},{"v":"Alice","l":"sv"}]"#,
            180,
        );
        stops_before_next_property(
            r#""@context":{"p":{"@id":"urn:p","@type":"@json"}},
               "urn:q":[1,2,3,4,5,6,7,8,9,0,1,2,3,4,5],"p":{}"#,
            160,
        );
    }

    #[test]
    fn graph_wrappers_stop_before_the_next_property() {
        stops_before_next_property(
            r#""@context":{"p":{"@id":"urn:p","@container":"@graph"}},
               "p":[{"urn:q":1},{"urn:q":2},{"urn:q":3},{"urn:q":4},
                    {"urn:q":5},{"urn:q":6},{"urn:q":7},{"urn:q":8}]"#,
            160,
        );
        stops_before_next_property(
            r#""@context":{"g":"@graph"},
               "urn:p":[{"g":{"urn:q":1}},{"g":{"urn:q":2}},{"g":{"urn:q":3}},{"g":{"urn:q":4}},
                        {"g":{"urn:q":5}},{"g":{"urn:q":6}},{"g":{"urn:q":7}},{"g":{"urn:q":8}}]"#,
            160,
        );
    }

    #[test]
    fn only_the_document_graph_can_lose_its_wrapper() {
        let context = r#"{"g":"@graph","q":"urn:q","id":"@id"}"#;
        let graphs = (0..10)
            .map(|i| format!(r#"{{"g":{{"q":{{"id":"urn:{i}"}}}}}}"#))
            .collect::<Vec<_>>()
            .join(",");
        let mut opts = JsonLdOptions::default();
        // Each completed graph object costs 25 units including its wrapper.
        let included =
            format!(r#"{{"@context":{context},"@included":[{graphs}],{LOAD_PROPERTY}}}"#);
        stops_before_load(&included, &opts, 245, 269);
        // A single included node has no intervening array.
        let graph = r#""@graph":{"urn:p":[1,1,1,1,1,1,1,1,1,1,1,1,1,1]}"#;
        let single = format!(r#"{{"@included":{{{graph}}},{LOAD_PROPERTY}}}"#);
        stops_before_load(&single, &opts, 140, 160);
        // Even at the root, a second retained member prevents reduction.
        let root = format!(r#"{{{graph},"urn:q":[],{LOAD_PROPERTY}}}"#);
        stops_before_load(&root, &opts, 140, 155);
        opts.expand_context = Some(Json::parse(context).unwrap());
        stops_before_load(&format!("[{graphs},{{{LOAD_PROPERTY}}}]"), &opts, 245, 259);
    }

    #[test]
    fn retained_identifiers_stop_before_the_next_property() {
        let id = r#""@id":"urn:rainbow""#;
        let colors = r#""urn:p":["red","orange","yellow","green","blue","indigo","violet"]"#;
        // The identifier (including its key) and the colors cost 197 units.
        for (fields, limit) in [
            (format!("{id},{colors},{LOAD_PROPERTY}"), 190),
            (format!("{colors},{id},{LOAD_PROPERTY}"), 196),
            (
                format!(r#"{id},"@nest":[{{{colors}}},{{{LOAD_PROPERTY}}}]"#),
                196,
            ),
        ] {
            let doc = format!(r#"{{"@context":{{"@language":"en"}},{fields}}}"#);
            stops_before_load(&doc, &JsonLdOptions::default(), limit, 206);
        }
        // A reference inside a property survives even without a second member.
        let nested = format!(
            r#"{{"@context":{{"@language":"en"}},{colors},"urn:q":{{{id},{LOAD_PROPERTY}}}}}"#
        );
        stops_before_load(&nested, &JsonLdOptions::default(), 190, 213);
    }

    #[test]
    fn list_wrappers_stop_before_the_next_property() {
        for items in [
            "[1],[2],[3],[4],[5],[6],[7],[8],[9],[0]",
            "1,2,3,4,5,6,7,8,9,0,1,2,3,4,5,6,7",
        ] {
            stops_before_next_property(
                &format!(
                    r#""@context":{{"p":{{"@id":"urn:p","@container":"@list"}}}},"p":[{items}]"#
                ),
                160,
            );
        }
        stops_before_next_property(
            r#""@context":{"l":"@list","i":"@index"},
               "urn:p":[{"l":[1],"i":"a"},{"l":[2],"i":"b"},{"l":[3],"i":"c"},
                        {"l":[4],"i":"d"},{"l":[5],"i":"e"},{"l":[6],"i":"f"},{"l":[7],"i":"g"}]"#,
            160,
        );
    }

    #[test]
    fn explicit_datatypes_are_charged_once() {
        // Six identical typed values cost 30 units each, plus eight for the
        // enclosing array, node, property name and property array.
        let fields = r#""@context":{"@vocab":"urn:0123456789"},
                       "urn:p":[{"@value":"x","@type":"t"},{"@value":"x","@type":"t"},
                                {"@value":"x","@type":"t"},{"@value":"x","@type":"t"},
                                {"@value":"x","@type":"t"},{"@value":"x","@type":"t"}]"#;
        stops_before_next_property(fields, 180);
        let doc = format!("{{{fields}}}");
        let mut limits = ToRdfLimits {
            max_bytes: 188,
            ..Default::default()
        };
        assert_eq!(limited(&doc, limits).unwrap(), 1);
        limits.max_bytes = 187;
        overflow(limited(&doc, limits).unwrap_err(), "size limit");

        // A node keeps the type array and its entries, but loses the @set wrapper.
        let fields = r#""@context":{"@vocab":"urn:0123456789"},
                       "urn:p":{"@set":{"@type":["t","t","t","t","t","t","t","t","t","t"]}}"#;
        stops_before_next_property(fields, 166);
        limits.max_bytes = 175;
        assert_eq!(limited(&format!("{{{fields}}}"), limits).unwrap(), 2);
    }

    #[test]
    fn quad_limit_counts_lists_compound_literals_and_duplicates() {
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

        // Different JSON numbers emit the same RDF integer before deduplication.
        let duplicates = r#"{"urn:p":[1,1.0]}"#;
        limits.max_quads = 1;
        overflow(limited(duplicates, limits).unwrap_err(), "quad");
        limits.max_quads = 2;
        assert_eq!(limited(duplicates, limits).unwrap(), 1);
    }

    struct Local;
    impl DocumentLoader for Local {
        fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
            let text = match url {
                "urn:root" => r#"{"@context":"urn:c","p":"ok"}"#,
                "urn:c" => r#"{"@context":{"p":"urn:p"}}"#,
                "urn:import" => r#"{"@context":{"name":{"@id":"urn:name"}}}"#,
                _ => unreachable!(),
            };
            Ok(RemoteDocument::new(text, url))
        }
    }

    #[test]
    fn imported_context_obeys_the_input_depth_limit() {
        let input = Json::parse(r#"{"@context":{"@import":"urn:import"},"name":"Alice"}"#).unwrap();
        let opts = JsonLdOptions::default();
        let mut limits = ToRdfLimits {
            max_depth: 2,
            ..Default::default()
        };
        overflow(
            to_rdf_with_limits(&input, &opts, &Local, limits).unwrap_err(),
            "depth limit",
        );
        limits.max_depth = 3;
        let quads = to_rdf_with_limits(&input, &opts, &Local, limits).unwrap();
        assert_eq!(quads.len(), 1);
        assert_eq!(quads[0].predicate, RdfTerm::iri("urn:name"));
    }

    enum Validation {
        None,
        Expand,
        ToRdf,
    }

    struct ValidatingLoader {
        body: &'static str,
        validation: Validation,
    }

    impl DocumentLoader for ValidatingLoader {
        fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
            let opts = JsonLdOptions::default();
            let parse = || Json::parse(self.body).unwrap();
            match self.validation {
                Validation::None => {}
                Validation::Expand => {
                    sparq_jsonld::expand(&parse(), &opts, &NoopLoader)?;
                }
                Validation::ToRdf => {
                    to_rdf(&parse(), &opts, &NoopLoader)?;
                }
            }
            Ok(RemoteDocument::new(self.body, url))
        }
    }

    #[test]
    fn loader_validation_has_its_own_expanded_payload() {
        let body = r#"{"urn:name":"Alexandra Richardson"}"#;
        let input = Json::Str("urn:doc".into());
        let opts = JsonLdOptions::default();
        let limits = ToRdfLimits {
            max_bytes: 72,
            ..Default::default()
        };
        let expected = convert(body);
        assert_eq!(expected.len(), 1);
        for validation in [Validation::None, Validation::Expand, Validation::ToRdf] {
            let loader = ValidatingLoader { body, validation };
            let quads = to_rdf_with_limits(&input, &opts, &loader, limits).unwrap();
            assert_eq!(quads, expected);
        }
    }

    #[test]
    fn loader_validation_shares_context_work_even_on_cache_hits() {
        let loader = ValidatingLoader {
            body: r#"{"@context":{"name":"urn:name"},"name":"Alice"}"#,
            validation: Validation::Expand,
        };
        let input = Json::Str("urn:doc".into());
        let opts = JsonLdOptions::default();
        let call = |limits| to_rdf_with_limits(&input, &opts, &loader, limits);
        // Each application applies one context and defines one term.
        let mut limits = ToRdfLimits {
            max_context_work: 12,
            ..Default::default()
        };
        assert_eq!(call(limits).unwrap().len(), 1);
        limits.max_context_work = 11;
        overflow(call(limits).unwrap_err(), "work budget");
    }

    #[test]
    fn loader_detail_does_not_change_context_error_codes() {
        struct Failing(JsonLdError);
        impl DocumentLoader for Failing {
            fn load_document(&self, _: &str) -> Result<RemoteDocument, JsonLdError> {
                Err(self.0.clone())
            }
        }
        use JsonLdErrorCode::{ContextOverflow, InvalidScopedContext, LoadingRemoteContextFailed};
        for failure in [
            JsonLdError::new(ContextOverflow),
            JsonLdError::with_detail(ContextOverflow, "loader error"),
            limited(
                "[]",
                ToRdfLimits {
                    max_bytes: 0,
                    ..Default::default()
                },
            )
            .unwrap_err(),
        ] {
            let loader = Failing(failure);
            for (text, expected) in [
                (r#"{"@context":"urn:c"}"#, LoadingRemoteContextFailed),
                (
                    r#"{"@context":{"@import":"urn:c"}}"#,
                    LoadingRemoteContextFailed,
                ),
                (
                    r#"{"@context":{"p":{"@id":"urn:p","@context":"urn:c"}}}"#,
                    InvalidScopedContext,
                ),
            ] {
                let input = Json::parse(text).unwrap();
                let opts = JsonLdOptions::default();
                assert_eq!(to_rdf(&input, &opts, &loader).unwrap_err().code(), expected);
                assert_eq!(
                    sparq_jsonld::expand(&input, &opts, &loader)
                        .unwrap_err()
                        .code(),
                    expected
                );
            }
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
        let opts = JsonLdOptions::default();
        let call = |limits| to_rdf_with_limits(&input, &opts, &Local, limits);
        let mut limits = ToRdfLimits {
            max_bytes: 55,
            ..Default::default()
        };
        overflow(call(limits).unwrap_err(), "size limit");
        limits.max_bytes = 128;
        assert_eq!(call(limits).unwrap().len(), 1);
        limits.max_depth = 1;
        overflow(call(limits).unwrap_err(), "depth limit");
    }

    #[test]
    fn expansion_context_obeys_the_input_depth_limit() {
        let input = Json::parse(r#"{"urn:p":1}"#).unwrap();
        let limits = ToRdfLimits {
            max_depth: 1,
            ..Default::default()
        };
        let call = |opts: &JsonLdOptions| to_rdf_with_limits(&input, opts, &NoopLoader, limits);
        let mut opts = JsonLdOptions::default();
        opts.expand_context = Some(Json::parse(r#"{"@context":{"a":"urn:a"}}"#).unwrap());
        overflow(call(&opts).unwrap_err(), "depth");
        opts.expand_context = None;
        assert_eq!(call(&opts).unwrap().len(), 1);
    }
}

/// Collects the calls [`to_rdf_sink`] makes, with labelled and fresh blank nodes told apart.
#[derive(Default)]
struct Recorder {
    fresh: usize,
    quads: Vec<String>,
}

impl RdfSink for Recorder {
    type Term = String;
    fn iri(&mut self, iri: &str) -> String {
        format!("<{iri}>")
    }
    fn labelled_blank(&mut self, label: &str) -> String {
        format!("_:{label}")
    }
    fn fresh_blank(&mut self) -> String {
        self.fresh += 1;
        format!("fresh{}", self.fresh)
    }
    fn typed_literal(&mut self, lexical: String, datatype: &str) -> String {
        format!("'{lexical}'^^{}", datatype.rsplit('#').next().unwrap())
    }
    fn language_literal(&mut self, text: String, lang: String, dir: Option<&str>) -> String {
        format!("'{text}'@{lang}--{}", dir.unwrap_or("none"))
    }
    fn quad(&mut self, s: &String, p: &String, o: String, g: Option<&String>) {
        let g = g.map_or("default", String::as_str);
        self.quads.push(format!("{s} {p} {o} {g}"));
    }
}

/// Converts the text and its parsed tree, which must agree, and returns the calls made.
fn try_record(
    doc: &str,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
    limits: ToRdfLimits,
) -> Result<Vec<String>, JsonLdError> {
    let (mut tree, mut text) = (Recorder::default(), Recorder::default());
    let from_tree = to_rdf_sink(
        &Json::parse(doc).unwrap(),
        options,
        loader,
        limits,
        &mut tree,
    );
    let from_text = to_rdf_sink_str(doc, options, loader, limits, &mut text);
    assert_eq!(
        from_text.as_ref().map_err(JsonLdError::code),
        from_tree.as_ref().map_err(JsonLdError::code),
        "{doc}"
    );
    from_text?;
    assert_eq!(text.quads, tree.quads, "{doc}");
    Ok(text.quads)
}

fn record(doc: &str) -> Vec<String> {
    let limits = ToRdfLimits::default();
    try_record(doc, &JsonLdOptions::default(), &NoopLoader, limits).unwrap_or_else(|e| panic!("{doc}: {e}"))
}

#[test]
fn a_top_level_array_converts_item_by_item() {
    for (doc, quads) in [
        ("[]", 0),
        (" [ ] ", 0),
        (r#"[1, "http://ex/a", null, [], {}, {"@value":1}]"#, 0),
        (r#"[{"@id":"_:a","urn:p":1}, [{"@id":"_:a","urn:p":{}}], {"urn:p":2}]"#, 3),
        // Only a document that is one such object is its default graph.
        (r#"{"@graph":[{"urn:p":1}]}"#, 1),
        (r#"[{"@graph":[{"urn:p":1}]}]"#, 1),
        // A context belongs to its own item.
        (r#"[{"@context":{"p":"urn:p"},"p":1},{"p":2}]"#, 1),
    ] {
        assert_eq!(record(doc).len(), quads, "{doc}");
    }
    assert!(record(r#"[{"@graph":[{"urn:p":1}]}]"#)[0].ends_with(" fresh1"));

    // The base and the expansion context reach every item.
    let mut options = JsonLdOptions::default();
    options.base = Some("http://ex/dir/".into());
    options.expand_context = Some(Json::parse(r#"{"p":"urn:p"}"#).unwrap());
    let doc = r#"[{"@id":"a","p":1},{"@id":"b","p":1}]"#;
    let quads = try_record(doc, &options, &NoopLoader, ToRdfLimits::default()).unwrap();
    assert_eq!(quads[1], "<http://ex/dir/b> <urn:p> '1'^^integer default");
}

#[test]
fn a_graph_after_its_context_converts_item_by_item() {
    let two = r#"[{"@id":"_:a","p":1},{"@id":"_:a","p":{"p":"x"}}]"#;
    for (context, graph, quads) in [
        (r#"{"p":"urn:p"}"#, two, 3),
        (r#" {"p":"urn:p"} "#, " [ ] ", 0),
        ("null", two, 0),
        (r#"[{"}],\\\"{[":"urn:p"},null,{"p":"urn:p"}]"#, two, 3),
        (r#"{"@vocab":"urn:"}"#, r#"[1,"a",null,[],{},{"@id":"urn:s"},[{"p":2},{"@value":"]"}]]"#, 1),
        (r#"{"p":"urn:p","g":"@graph"}"#, r#"[{"g":[{"p":1}]},{"@id":"urn:g","g":[{"p":1}]}]"#, 2),
        // A context that does not propagate leaves the nodes in the graph.
        (r#"{"@propagate":false,"p":"urn:p"}"#, two, 0),
        (r#"{"p":"urn:p"}"#, r#"{"p":1}"#, 1),
        (r#"{"p":"urn:p"}"#, "3", 0),
    ] {
        for doc in [
            format!(r#"{{"@context":{context},"@graph":{graph}}}"#),
            format!(r#" {{ "@context" : {context} , "@graph" : {graph} }} "#),
            format!(r#"{{"@graph":{graph},"@context":{context}}}"#),
        ] {
            assert_eq!(record(&doc).len(), quads, "{doc}");
        }
    }
    // More members, or a second one with the same key, make it another document.
    for (rest, quads) in [
        (r#""@id":"urn:g""#, ["_:a <urn:p> '1'^^integer <urn:g>"]),
        (r#""@graph":[{"@id":"_:b","p":1}]"#, ["_:b <urn:p> '1'^^integer default"]),
        (r#""@context":{"p":"urn:q"}"#, ["_:a <urn:q> '1'^^integer default"]),
    ] {
        let doc = format!(r#"{{"@context":{{"p":"urn:p"}},"@graph":[{{"@id":"_:a","p":1}}],{rest}}}"#);
        assert_eq!(record(&doc), quads, "{doc}");
    }

    let (options, default) = (JsonLdOptions::default(), ToRdfLimits::default());
    let refused = |context: &str, graph: &str, limits| {
        let doc = format!(r#"{{"@context":{context},"@graph":{graph}}}"#);
        try_record(&doc, &options, &NoopLoader, limits).is_err()
    };
    assert!(refused(r#"{"p":1}"#, two, default));
    assert!(refused(r#""urn:not-loaded""#, two, default));
    assert!(refused("{}", r#"[{"@id":"urn:a","@index":"x"},{"@id":"urn:a","@index":"y"}]"#, default));
    // The object and its array are levels of their own.
    let limits = ToRdfLimits { max_depth: 3, ..default };
    assert!(!refused("{}", r#"[{"urn:p":1}]"#, limits));
    assert!(refused("{}", r#"[{"urn:p":[1]}]"#, limits));
    assert!(refused(r#"{"p":{"@id":"urn:p","@context":{"q":{}}}}"#, "[]", limits));
}

#[test]
fn items_of_an_array_share_the_limits_and_the_index_check() {
    let options = JsonLdOptions::default();
    let default = ToRdfLimits::default();
    let array = |item: &str, n| format!("[{}]", vec![item; n].join(","));
    let refused = |doc: &str, limits| try_record(doc, &options, &NoopLoader, limits).is_err();

    let quad = r#"{"@id":"urn:s","urn:p":1}"#;
    for (limits, fits) in [
        (ToRdfLimits { max_quads: 8, ..default }, 8),
        (ToRdfLimits { max_bytes: 400, ..default }, 4),
    ] {
        assert!(!refused(&array(quad, fits), limits));
        assert!(refused(&array(quad, 200), limits));
    }
    let with_context = r#"{"@context":{"a":"urn:a","b":"urn:b"},"a":1}"#;
    let limits = ToRdfLimits { max_context_work: 100, ..default };
    assert!(!refused(&array(with_context, 2), limits));
    assert!(refused(&array(with_context, 200), limits));
    // The array is a level of its own.
    let limits = ToRdfLimits { max_depth: 2, ..default };
    assert!(!refused(&array(quad, 2), limits));
    assert!(refused(&array(r#"{"urn:p":[1]}"#, 2), limits));

    assert!(refused(r#"[{"@id":"urn:a","@index":"x"},{"@id":"urn:a","@index":"y"}]"#, default));
}

#[test]
fn memory_is_limited_for_each_item() {
    let limits = ToRdfLimits { max_memory: 3_000, ..Default::default() };
    let refused = |doc: &str| {
        let (options, mut sink) = (JsonLdOptions::default(), Recorder::default());
        match to_rdf_sink_str(doc, &options, &NoopLoader, limits, &mut sink) {
            Ok(()) => false,
            Err(error) => {
                assert_eq!(error.limit_message(), Some(sparq_jsonld::rdf_text::TOO_MUCH_MEMORY));
                true
            }
        }
    };
    let node = |n| format!(r#"{{"urn:p":[{}]}}"#, vec!["1"; n].join(","));
    assert!(!refused(&node(5)));
    assert!(refused(&node(30)));
    for wrap in [|items: &str| format!("[{items}]"), |items: &str| format!(r#"{{"@context":{{}},"@graph":[{items}]}}"#)] {
        assert!(!refused(&wrap(&vec![node(5); 100].join(","))));
        assert!(refused(&wrap(&[node(5), node(30)].join(","))));
    }
    // The parts that a map or a list adds count too.
    let map = |n: usize| {
        let entries: Vec<_> = (0..n).map(|i| format!(r#""urn:{i}":{{}}"#)).collect();
        format!(r#"{{"@context":{{"p":{{"@id":"urn:p","@container":"@id"}}}},"p":{{{}}}}}"#, entries.join(","))
    };
    assert!(!refused(&map(3)));
    assert!(refused(&map(20)));
}

#[test]
fn malformed_text_has_the_whole_parsers_error() {
    let quad = r#"{"@id":"urn:s","urn:p":1}"#;
    let deep = format!("{}{}", "[".repeat(300), "]".repeat(300));
    let deep_graph = format!(r#"{{"@context":{{}},"@graph":{deep}}}"#);
    let graph = |rest: &str| format!(r#"{{"@context":{{}},"@graph":{rest}"#);
    let graphs = ["", "[", "[1", "[1}", "[1]", "[1]]", "[1]}}", "[1}]", "[1,]}", "[1 2]}", "[,]}", "[1]} x", "[\"}"]
        .map(graph);
    let arrays = ["", "[", "[,]", "[1,]", "[1 2]", "[1", "[1]]", "[1] x", "[] ]", "[1}", "{", &deep, &deep_graph];
    let contexts = [r#"{"@context":{,"@graph":[1]}"#, r#"{"@context":x,"@graph":[1]}"#, r#"{"@context":,"@graph":[1]}"#,
        r#"{"@context":nullx,"@graph":[1]}"#, r#"{"@context":null"a","@graph":[1]}"#, r#"{"@context":null{,"@graph":[1]}"#,
        r#"{"@context":1-,"@graph":[1]}"#, r#"{"@context":{"a":1},"@graph":[{"@id":"urn:s","p":1},]}"#];
    for text in arrays.into_iter().chain(contexts).chain(graphs.iter().map(String::as_str)) {
        for doc in [text.to_string(), text.replacen('1', quad, 1)] {
            let whole = Json::parse(&doc).unwrap_err();
            let mut sink = Recorder::default();
            let limits = ToRdfLimits::for_input_len(doc.len());
            let options = JsonLdOptions::default();
            let error = to_rdf_sink_str(&doc, &options, &NoopLoader, limits, &mut sink).unwrap_err();
            let expected = match error.limit_message() {
                Some(limit) => {
                    assert!(doc.contains(&deep), "{doc}: {limit}");
                    whole.message.clone()
                }
                None => whole.to_string(),
            };
            assert!(error.to_string().ends_with(&expected), "{doc}: {error} / {whole}");
        }
    }
}

#[test]
fn a_sink_sees_document_labels_directions_and_graphs() {
    assert_eq!(
        record(
            r#"{"@id":"urn:g","@graph":{"@id":"_:b0","urn:p":[
                 {"urn:q":1},
                 {"@value":"x","@language":"HE","@direction":"rtl"},
                 {"@value":"x","@language":"he"}]}}"#
        ),
        [
            "fresh1 <urn:q> '1'^^integer <urn:g>",
            "_:b0 <urn:p> fresh1 <urn:g>",
            "_:b0 <urn:p> 'x'@he--rtl <urn:g>",
            "_:b0 <urn:p> 'x'@he--none <urn:g>",
        ]
    );
}

#[test]
fn repeated_values_and_wide_nodes_make_the_same_dataset() {
    // More properties than are looked up by scanning, each also reached through @nest.
    let fields = |v: &str| {
        (0..60)
            .map(|i| format!(r#""urn:p{i}":["{v}",{{"@id":"urn:o"}},"same"]"#))
            .collect::<Vec<_>>()
            .join(",")
    };
    let doc = format!(
        r#"{{"@id":"urn:s",{},"@nest":{{{}}}}}"#,
        fields("a"),
        fields("b")
    );
    let quads = convert(&doc);
    assert_eq!(quads.len(), 60 * 4);
    let long = format!(r#"{{"urn:p":[{}]}}"#, vec!["1"; 50].join(","));
    assert_eq!(convert(&long).len(), 1);
}

fn compound(doc: &str) -> usize {
    let mut options = JsonLdOptions::default();
    options.rdf_direction = RdfDirection::CompoundLiteral;
    let quads = to_rdf(&Json::parse(doc).unwrap(), &options, &NoopLoader).unwrap();
    quads.len()
}

#[test]
fn a_repeated_directional_value_is_one_compound_literal() {
    // The quad that links to it, its value and its direction.
    let value = r#"{"@value":"x","@direction":"rtl"}"#;
    let node = |values: &str| format!(r#"{{"@id":"urn:s","urn:p":[{values}]}}"#);
    let twice = format!("{value},{value}");
    assert_eq!(compound(&node(&twice)), 3);
    assert_eq!(compound(&format!("[{0},{0}]", node(value))), 3);
    // Beyond the number of values that are compared with one another.
    let many: String = (0..16).map(|i| format!("{i},")).collect();
    assert_eq!(compound(&node(&(many + &twice))), 16 + 3);
    // Another subject, property or graph has its own.
    let others = format!(
        r#"[{{"@id":"urn:s","urn:p":{value},"urn:q":{value}}},{{"urn:p":{value}}},{{"urn:p":{value}}},
            {{"@id":"urn:g","@graph":{{"@id":"urn:s","urn:p":{value}}}}}]"#
    );
    assert_eq!(compound(&others), 5 * 3);
}

#[test]
fn nothing_is_left_of_a_value_whose_quad_is_dropped() {
    for doc in [
        r#"{"@id":"urn:s","_:p":{"@list":[1,2]}}"#,
        r#"{"@id":"urn:s","urn:a b":{"@list":[1,[2]]}}"#,
        r#"{"@id":"a b","urn:p":{"@list":[1,2]}}"#,
        r#"{"@id":"a b","@graph":{"@id":"urn:s","urn:p":{"@list":[1]}}}"#,
        r#"{"@id":"urn:s","_:p":{"@value":"x","@direction":"rtl"}}"#,
        // Such values are not converted, so they cannot fail to be either.
        r#"{"@id":"a b","urn:p":1e999}"#,
        r#"{"@id":"urn:s","_:p":{"@list":[1e999,{"@type":"@json","@value":1e999}]}}"#,
    ] {
        assert_eq!(compound(doc), 0, "{doc}");
    }
    // The nodes in it are still converted.
    let nested = r#"{"@id":"urn:s","_:p":{"@list":[{"@id":"urn:o","urn:q":1}]}}"#;
    assert_eq!(record(nested), ["<urn:o> <urn:q> '1'^^integer default"]);
}

#[test]
fn nodes_in_a_list_that_is_directly_in_a_graph_are_converted() {
    let doc = r#"{"@context":{"g":{"@id":"urn:g","@container":"@graph"}},"@id":"urn:x",
        "g":{"@list":[{"@id":"urn:s","urn:p":1},{"@list":[{"@id":"urn:t","urn:p":2}]}]}}"#;
    assert_eq!(
        record(doc),
        [
            "<urn:s> <urn:p> '1'^^integer fresh1",
            "<urn:t> <urn:p> '2'^^integer fresh1",
            "<urn:x> <urn:g> fresh1 default",
        ]
    );
}

#[test]
fn an_index_conflicts_only_within_one_graph() {
    let node = |index: &str| format!(r#"{{"@id":"urn:a","@index":"{index}","urn:p":1}}"#);
    let (one, two) = (node("1"), node("2"));
    // Different graphs, of which two have no name.
    let doc = format!(
        r#"[{one},{{"@graph":{two},"urn:n":1}},{{"@graph":{one},"urn:n":2}},{{"@id":"urn:g","@graph":{two}}}]"#
    );
    assert_eq!(convert(&doc).len(), 6);
    for conflict in [
        format!("[{one},{two}]"),
        format!(r#"[{{"@id":"urn:g","@graph":{one}}},{{"@id":"urn:g","@graph":{two}}}]"#),
        format!(
            r#"{{"@context":{{"g":{{"@id":"urn:g","@container":"@graph"}}}},"g":{{"@list":[{one},{two}]}}}}"#
        ),
    ] {
        let input = Json::parse(&conflict).unwrap();
        let error = to_rdf(&input, &JsonLdOptions::default(), &NoopLoader).unwrap_err();
        assert_eq!(error.code().as_str(), "conflicting indexes", "{conflict}");
    }
}

#[test]
fn included_nodes_and_graphs_without_a_valid_name() {
    let doc = r#"{"@id":"urn:s","@included":{"@id":"urn:i","urn:p":1},
        "urn:q":{"@id":"a b","@graph":[
            {"@id":"urn:t","@type":"urn:T","urn:p":[2,{"@id":"urn:o"}]},{"@id":"urn:g","@graph":{"@id":"urn:u","urn:p":3}}]}}"#;
    assert_eq!(
        record(doc),
        [
            "<urn:i> <urn:p> '1'^^integer default",
            "<urn:u> <urn:p> '3'^^integer <urn:g>",
        ]
    );
}

#[test]
fn wide_reverse_maps_keep_every_value() {
    // Through a map and terms, beside forward properties of the same names in another order. Each
    // has more members than are looked up by scanning.
    let map: Vec<_> = (0..60)
        .map(|i| format!(r#""urn:p{i}":{{"@id":"urn:o"}}"#))
        .collect();
    let terms: Vec<_> = (0..60)
        .map(|i| format!(r#""r{i}":{{"@reverse":"urn:p{i}"}}"#))
        .collect();
    let uses: Vec<_> = (0..60)
        .map(|i| format!(r#""r{i}":[{{"@id":"urn:u"}},{{"@id":"urn:v"}}]"#))
        .collect();
    let forward: Vec<_> = (0..60)
        .rev()
        .map(|i| format!(r#""urn:p{i}":{i}"#))
        .collect();
    let doc = format!(
        r#"{{"@context":{{{}}},"@id":"urn:s",{},"@reverse":{{{}}},{}}}"#,
        terms.join(","),
        forward.join(","),
        map.join(","),
        uses.join(",")
    );
    let mut quads = record(&doc);
    quads.sort();
    let mut expected: Vec<_> = (0..60)
        .flat_map(|i| {
            let mut quads = vec![format!("<urn:s> <urn:p{i}> '{i}'^^integer default")];
            for s in ["o", "u", "v"] {
                quads.push(format!("<urn:{s}> <urn:p{i}> <urn:s> default"));
            }
            quads
        })
        .collect();
    expected.sort();
    assert_eq!(quads, expected);
}

/// The least value of a limit with which the text converts.
fn least(doc: &str, limits: impl Fn(usize) -> ToRdfLimits) -> usize {
    let accepted = |limit: usize| {
        let (options, mut sink) = (JsonLdOptions::default(), Recorder::default());
        to_rdf_sink_str(doc, &options, &NoopLoader, limits(limit), &mut sink).is_ok()
    };
    let (mut low, mut high) = (0, 1 << 30);
    while high - low > 1 {
        let middle = (low + high) / 2;
        if accepted(middle) { high = middle } else { low = middle }
    }
    high
}

fn memory_needed(doc: &str) -> usize {
    least(doc, |max_memory| ToRdfLimits { max_memory, ..Default::default() })
}

/// `n` terms, each with an IRI of a few bytes more than `len`.
fn terms(n: usize, len: usize) -> String {
    let pad = "x".repeat(len);
    (0..n).map(|i| format!(r#""t{i}":"urn:{pad}{i}""#)).collect::<Vec<_>>().join(",")
}

/// Nested objects, for each of which the context of `p` defines its terms anew. All of them stay
/// in use.
fn redefined(terms: &str, levels: usize, inner: &str) -> String {
    let (open, close) = (r#""p":{"#.repeat(levels), "}".repeat(levels));
    format!(r#"{{"@context":[{{"p":{{"@id":"urn:p","@context":{{{terms}}}}}}}],{open}{inner}{close}}}"#)
}

/// Nested objects, each with a context that adds a term to a large one.
fn extended(terms: &str, levels: usize) -> String {
    let open: String = (0..levels).map(|i| format!(r#""urn:p":{{"@context":{{"own{i}":"urn:o"}},"#)).collect();
    format!(r#"{{"@context":{{{terms}}},{open}"t1":1{}}}"#, "}".repeat(levels))
}

#[test]
fn memory_covers_the_input_what_expansion_adds_and_the_contexts() {
    let n = 100;
    // Nothing is left of the nulls, but the input holds them.
    let nulls = memory_needed(&format!(r#"{{"urn:p":[{}]}}"#, vec!["null"; n].join(",")));
    assert!(nulls > 50 * n, "{nulls}");
    // Each entry becomes an object with an identifier.
    let entries = (0..n).map(|i| format!(r#""urn:{i}":{{}}"#)).collect::<Vec<_>>().join(",");
    let map = format!(r#"{{"@context":{{"p":{{"@id":"urn:p","@container":"@id"}}}},"p":{{{entries}}}}}"#);
    let map = memory_needed(&map);
    assert!(map > 300 * n, "{map}");
    let nested = |levels: usize| memory_needed(&redefined(&terms(n, 0), levels, r#""t1":1"#));
    let (few, many) = (nested(10), nested(40));
    assert!(many - few > 30 * n * 500, "{few} {many}");
    // Contexts that share their definitions still have a table each.
    let nested = |levels: usize| memory_needed(&extended(&terms(10 * n, 0), levels));
    let (few, many) = (nested(10), nested(40));
    assert!(many - few > 30 * 10 * n * 30, "{few} {many}");
}

#[test]
fn context_work_covers_copies_and_the_text_of_definitions() {
    let work = |doc: &str| least(doc, |max_context_work| ToRdfLimits { max_context_work, ..Default::default() });
    // Each level copies a table of 1,000 terms, for a quarter of a unit each.
    let copies = work(&extended(&terms(1_000, 0), 40)) - work(&extended(&terms(1_000, 0), 10));
    assert!((30 * 250..30 * 300).contains(&copies), "{copies}");
    // The IRIs count that the terms expand to, not only the text of the context.
    let compact = terms(100, 0).replace("urn:", "pre:");
    let expanded = |len: usize| {
        work(&format!(r#"{{"@context":{{"pre":"urn:{}:",{compact}}},"t1":1}}"#, "x".repeat(len)))
    };
    let (short, long) = (expanded(0), expanded(320));
    assert!((500..600).contains(&(long - short)), "{short} {long}");
}

/// A loader can run conversions of its own while a document is converted.
#[test]
fn a_conversion_that_a_loader_runs_has_a_memory_limit_of_its_own() {
    struct Converting(String, ToRdfLimits);
    impl DocumentLoader for Converting {
        fn load_document(&self, url: &str) -> Result<sparq_jsonld::RemoteDocument, JsonLdError> {
            to_rdf_sink_str(&self.0, &JsonLdOptions::default(), &NoopLoader, self.1, &mut Recorder::default())?;
            Ok(sparq_jsonld::RemoteDocument::new(r#"{"@context":{"remote":"urn:r"}}"#, url))
        }
    }
    let limits = |max_memory: usize| ToRdfLimits { max_memory, ..Default::default() };
    let inner = redefined(&terms(100, 0), 20, r#""t1":1"#);
    // Conversions keep a few small contexts for the next one, so this can be a little low.
    let needed = memory_needed(&inner) * 5 / 4;
    let convert = |doc: &str, max_memory: usize, inner_limit: usize| {
        let loader = Converting(inner.clone(), limits(inner_limit));
        let (options, mut sink) = (JsonLdOptions::default(), Recorder::default());
        to_rdf_sink_str(doc, &options, &loader, limits(max_memory), &mut sink)
    };
    // The inner conversion does not count what the outer one holds.
    let late = redefined(&terms(100, 0), 40, r#""@context":"urn:c","t1":1"#);
    convert(&late, 1 << 30, needed).unwrap();
    assert!(convert(&late, 1 << 30, needed / 2).is_err());
    // The outer one goes on counting after it, and does not count what the inner one held.
    let alone = redefined(&terms(100, 0), 10, r#""t1":1"#);
    let early = alone.replacen("[{", r#"["urn:c",{"#, 1);
    let outer = memory_needed(&alone) * 5 / 4;
    assert!(outer < needed);
    for inner_limit in [needed, usize::MAX] {
        convert(&early, outer, inner_limit).unwrap();
        assert!(convert(&early, outer / 2, inner_limit).is_err());
    }
}
