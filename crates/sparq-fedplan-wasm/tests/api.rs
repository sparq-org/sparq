//! Native tests of the JSON API behind `FederationPlanner.explain`.
//!
//! The planner's decisions are tested in `sparq-fedplan`. These tests check the translation:
//! the JSON answer must equal a direct call of the planner, and input the planner would
//! silently mishandle must be refused.

use serde_json::{json, Value};
use sparq_fedplan::{
    plan_bgp, select_sources, Bgp, CharSet, ClassPartition, JoinNode, PlanOptions, PredPartition,
    SourceDescriptor, SourceId, Term, TriplePattern, Var,
};
use sparq_fedplan_wasm::{
    explain_json, MAX_CHARACTERISTIC_SETS, MAX_PATTERNS, MAX_REQUEST_BYTES, MAX_SOURCES,
    MAX_TERM_BYTES,
};

const NAME: &str = "http://xmlns.com/foaf/0.1/name";
const KNOWS: &str = "http://xmlns.com/foaf/0.1/knows";
const CREATOR: &str = "http://purl.org/dc/terms/creator";
const LAT: &str = "http://www.w3.org/2003/01/geo/wgs84_pos#lat";
const LONG: &str = "http://www.w3.org/2003/01/geo/wgs84_pos#long";
const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// The site's captured sample (`site/src/lib/federation.ts` is checked against the same file
/// by `site/test/federation.test.mjs`).
fn sample() -> Value {
    serde_json::from_str(include_str!("fixtures/surface-federation.json")).unwrap()
}

fn with_options(request: &Value, options: Value) -> Value {
    let mut request = request.clone();
    request["options"] = options;
    request
}

fn explain(request: &Value) -> Result<Value, String> {
    explain_json(&request.to_string()).map(|s| serde_json::from_str(&s).unwrap())
}

fn var(name: &str) -> Term {
    Term::Var(Var::new(name))
}

fn iri(iri: &str) -> Term {
    Term::Iri(iri.into())
}

fn part(predicate: &str, triples: u64, subjects: u64, objects: u64) -> PredPartition {
    PredPartition {
        predicate: predicate.into(),
        triples,
        distinct_subjects: subjects,
        distinct_objects: objects,
    }
}

/// What the planner itself answers, written out as the API's JSON shape.
fn direct(bgp: &Bgp, sources: &[SourceDescriptor], options: &PlanOptions) -> Value {
    fn steps(node: &JoinNode, out: &mut Vec<Value>) {
        if let JoinNode::Join {
            left,
            right,
            algo,
            cardinality,
            cost,
        } = node
        {
            steps(left, out);
            out.push(json!({
                "right": right, "algo": format!("{algo:?}"), "cardinality": cardinality, "cost": cost,
            }));
        }
    }
    let selection = select_sources(bgp, sources);
    let plan = plan_bgp(bgp, &selection, sources, options).unwrap();
    let mut joins = Vec::new();
    steps(&plan.root, &mut joins);
    json!({
        "selection": selection.iter().map(|p| {
            let retained: Vec<usize> = p.candidates.iter().map(|c| c.source).collect();
            json!({
                "pattern": p.pattern,
                "retained": p.candidates.iter().map(|c| json!({
                    "source": c.source, "estimatedCardinality": c.estimated_cardinality,
                })).collect::<Vec<_>>(),
                "pruned": (0..sources.len()).filter(|s| !retained.contains(s)).collect::<Vec<_>>(),
                "total": p.total_cardinality(),
            })
        }).collect::<Vec<_>>(),
        "plan": {
            "joinOrder": plan.join_order(),
            "steps": joins,
            "totalCost": plan.total_cost,
            "rootCardinality": plan.root.cardinality(),
        },
    })
}

/// JSON equality with every number compared as `f64` (`12000` and `12000.0` are the same
/// number to JavaScript, but not to `serde_json::Value`).
fn assert_same(got: &Value, want: &Value, context: &str) {
    fn floats(v: &Value) -> Value {
        match v {
            Value::Number(n) => json!(n.as_f64().unwrap()),
            Value::Array(a) => a.iter().map(floats).collect(),
            Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), floats(v))).collect(),
            other => other.clone(),
        }
    }
    assert_eq!(floats(got), floats(want), "{context}");
}

#[test]
fn site_sample_equals_the_live_api_and_a_direct_planner_call() {
    let sources = [
        SourceDescriptor::builder(SourceId::new("https://social.example/sparql"))
            .total_triples(50_000)
            .predicate(part(NAME, 2_000, 2_000, 1_970))
            .predicate(part(KNOWS, 8_000, 800, 1_800))
            .char_set(CharSet {
                predicates: vec![NAME.into(), KNOWS.into()],
                subjects: 800,
                avg_multiplicity: vec![1.0, 10.0],
            })
            .char_set(CharSet {
                predicates: vec![NAME.into()],
                subjects: 1_200,
                avg_multiplicity: vec![1.0],
            })
            .build(),
        SourceDescriptor::builder(SourceId::new("https://pubs.example/sparql"))
            .total_triples(90_000)
            .predicate(part(CREATOR, 12_000, 9_000, 3_000))
            .predicate(part(NAME, 900, 900, 890))
            .build(),
        SourceDescriptor::builder(SourceId::new("https://geo.example/sparql"))
            .total_triples(30_000)
            .predicate(part(LAT, 15_000, 15_000, 14_000))
            .predicate(part(LONG, 15_000, 15_000, 14_000))
            .build(),
    ];
    let bgp = Bgp::new(vec![
        TriplePattern::new(var("paper"), iri(CREATOR), var("author")),
        TriplePattern::new(var("author"), iri(NAME), var("name")),
        TriplePattern::new(var("author"), iri(KNOWS), var("friend")),
    ]);
    let defaults = PlanOptions::default;
    let options = [
        ("default", defaults()),
        (
            "pricier-round-trips",
            PlanOptions {
                request_cost: 2.0,
                ..defaults()
            },
        ),
        (
            "bounded-memory",
            PlanOptions {
                request_cost: 2.0,
                stream_threshold: 10_000.0,
                ..defaults()
            },
        ),
    ];

    let sample = sample();
    let scenarios = sample["scenarios"].as_array().unwrap();
    assert_eq!(scenarios.len(), options.len());
    for (scenario, (id, options)) in scenarios.iter().zip(&options) {
        assert_eq!(scenario["id"], *id);
        let live = explain(&with_options(
            &sample["request"],
            scenario["options"].clone(),
        ))
        .unwrap();
        assert_same(&live, &direct(&bgp, &sources, options), id);
        // If this fails after a planner change, paste `live` into the fixture and update
        // site/src/lib/federation.ts to match.
        assert_same(&scenario["response"], &live, id);
    }
}

/// Classes, bound terms, complete authorities, unsorted characteristic sets and predicate
/// selectivity all change the planner's answer, so dropping any of them in translation fails.
#[test]
fn every_descriptor_field_and_option_reaches_the_planner() {
    let request = json!({
        "sources": [
            {
                "id": "https://a.example/sparql",
                "totalTriples": 700,
                "predicates": [
                    {"predicate": TYPE, "triples": 90, "distinctSubjects": 80, "distinctObjects": 3},
                    {"predicate": NAME, "triples": 400, "distinctSubjects": 200, "distinctObjects": 50},
                    {"predicate": KNOWS, "triples": 210, "distinctSubjects": 70, "distinctObjects": 30},
                ],
                "classes": [{"class": "https://a.example/Person", "entities": 80}],
                "characteristicSets": [{
                    "subjects": 60,
                    "predicates": [
                        {"predicate": NAME, "avgMultiplicity": 2.5},
                        {"predicate": KNOWS, "avgMultiplicity": 3},
                    ],
                }],
            },
            {
                "id": "https://b.example/sparql",
                "totalTriples": 5000,
                "predicates": [
                    {"predicate": TYPE, "triples": 10, "distinctSubjects": 10, "distinctObjects": 1},
                    {"predicate": NAME, "triples": 1000, "distinctSubjects": 900, "distinctObjects": 10},
                ],
                "classes": [{"class": "https://b.example/Place", "entities": 10}],
                "authoritiesComplete": true,
            },
        ],
        "patterns": [
            ["?x", format!("<{TYPE}>"), "<https://a.example/Person>"],
            ["?x", format!("<{NAME}>"), "\"Ada\"@en"],
            ["?x", format!("<{KNOWS}>"), "?y"],
            ["<https://a.example/ada>", format!("<{NAME}>"), "?n"],
            ["?y", format!("<{NAME}>"), "?z"],
            ["?y", "?p", "?o"],
        ],
        "options": {"requestCost": 0.5, "streamThreshold": 20, "usePredicateSelectivity": true},
    });
    let a = SourceDescriptor::builder(SourceId::new("https://a.example/sparql"))
        .total_triples(700)
        .predicate(part(TYPE, 90, 80, 3))
        .predicate(part(NAME, 400, 200, 50))
        .predicate(part(KNOWS, 210, 70, 30))
        .class(ClassPartition {
            class: "https://a.example/Person".into(),
            entities: 80,
        })
        .char_set(CharSet {
            predicates: vec![KNOWS.into(), NAME.into()],
            subjects: 60,
            avg_multiplicity: vec![3.0, 2.5],
        })
        .build();
    let b = SourceDescriptor::builder(SourceId::new("https://b.example/sparql"))
        .total_triples(5000)
        .predicate(part(TYPE, 10, 10, 1))
        .predicate(part(NAME, 1000, 900, 10))
        .class(ClassPartition {
            class: "https://b.example/Place".into(),
            entities: 10,
        })
        .authorities_complete()
        .build();
    let bgp = Bgp::new(vec![
        TriplePattern::new(var("x"), iri(TYPE), iri("https://a.example/Person")),
        TriplePattern::new(var("x"), iri(NAME), Term::Literal("\"Ada\"@en".into())),
        TriplePattern::new(var("x"), iri(KNOWS), var("y")),
        TriplePattern::new(iri("https://a.example/ada"), iri(NAME), var("n")),
        TriplePattern::new(var("y"), iri(NAME), var("z")),
        TriplePattern::new(var("y"), var("p"), var("o")),
    ]);
    let options = PlanOptions {
        request_cost: 0.5,
        stream_threshold: 20.0,
        use_predicate_selectivity: true,
    };
    let got = explain(&request).unwrap();
    assert_same(&got, &direct(&bgp, &[a, b], &options), "full request");
    // Class pruning and complete authorities both removed source 1.
    assert_eq!(got["selection"][0]["pruned"], json!([1]));
    assert_eq!(got["selection"][3]["pruned"], json!([1]));

    for key in ["requestCost", "streamThreshold", "usePredicateSelectivity"] {
        let mut without = request.clone();
        without["options"].as_object_mut().unwrap().remove(key);
        assert_ne!(explain(&without).unwrap(), got, "{key} has no effect");
    }
}

/// A single-source, single-pattern request to break one field at a time.
fn minimal() -> Value {
    json!({
        "sources": [{
            "id": "https://a.example/sparql",
            "predicates": [
                {"predicate": NAME, "triples": 5, "distinctSubjects": 5, "distinctObjects": 5},
            ],
            "characteristicSets": [
                {"subjects": 5, "predicates": [{"predicate": NAME, "avgMultiplicity": 1}]},
            ],
        }],
        "patterns": [["?s", format!("<{NAME}>"), "?o"]],
    })
}

#[test]
fn a_pattern_no_source_can_answer_still_plans() {
    let mut request = minimal();
    request["patterns"][0][1] = json!(format!("<{KNOWS}>"));
    let got = explain(&request).unwrap();
    assert_eq!(got["selection"][0]["retained"], json!([]));
    assert_eq!(got["selection"][0]["pruned"], json!([0]));
    assert_eq!(got["selection"][0]["total"].as_f64().unwrap().to_bits(), 0);
    assert_eq!(got["plan"]["rootCardinality"], json!(0.0));
    assert_eq!(got["plan"]["steps"], json!([]));
}

#[test]
fn malformed_requests_are_refused_with_a_message_naming_the_problem() {
    let part = |p: &str| json!({"predicate": p, "triples": 1, "distinctSubjects": 1, "distinctObjects": 1});
    let class = json!({"class": KNOWS, "entities": 1});
    // (JSON pointer, replacement, text the message must contain)
    let cases = [
        ("/sources", json!([]), "sources: at least one"),
        ("/patterns", json!([]), "patterns: at least one"),
        ("/patterns/0", json!(["?s", "?p"]), "invalid length 2"),
        ("/patterns/0/0", json!("s"), "patterns[0]: \"s\" is not a term"),
        ("/patterns/0/0", json!("?"), "patterns[0]: \"?\" is not a variable"),
        ("/patterns/0/0", json!("?a b"), "is not a variable"),
        ("/patterns/0/0", json!("\"x\""), "subject \"x\" is a literal"),
        ("/patterns/0/0", json!("_:b"), "_:b is not supported"),
        ("/patterns/0/1", json!("\"x\""), "predicate \"x\" is a literal"),
        ("/patterns/0/2", json!("<not absolute>"), "is not a term"),
        ("/sources/0/id", json!(""), "sources[0]: id must not be empty"),
        ("/sources/0/id", json!("x".repeat(MAX_TERM_BYTES + 1)), "id is 2049 bytes"),
        ("/sources/0/predicates", json!([part("name")]), "\"name\" is not an absolute IRI"),
        (
            "/sources/0/predicates",
            json!([part(NAME), part(NAME)]),
            "sources[0]: predicate http://xmlns.com/foaf/0.1/name is declared twice",
        ),
        ("/sources/0/classes", json!([class, class]), "declared twice"),
        ("/sources/0/predicates/0/triples", json!(-1), "expected u64"),
        ("/sources/0/predicates/0/triples", json!(1.5), "expected u64"),
        ("/sources/0/predicates/0/triples", Value::Null, "expected u64"),
        (
            "/sources/0/characteristicSets/0/predicates",
            json!([
                {"predicate": NAME, "avgMultiplicity": 1},
                {"predicate": NAME, "avgMultiplicity": 2},
            ]),
            "sources[0]: characteristicSets[0]: predicate http://xmlns.com/foaf/0.1/name is listed twice",
        ),
        (
            "/sources/0/characteristicSets/0/predicates/0/avgMultiplicity",
            json!(-1),
            "avgMultiplicity must not be negative",
        ),
        ("/options", json!({"requestCost": -1}), "options.requestCost must not be negative"),
        ("/options", json!({"streamThreshold": -1}), "options.streamThreshold must not"),
        ("/options", json!({"request_cost": 1}), "unknown field `request_cost`"),
    ];
    for (pointer, replacement, message) in cases {
        let mut request = with_options(&minimal(), json!({}));
        if pointer == "/sources/0/classes" {
            request["sources"][0]["classes"] = replacement.clone();
        } else {
            *request.pointer_mut(pointer).unwrap() = replacement.clone();
        }
        let error = explain(&request).expect_err(&format!("{pointer} = {replacement}"));
        assert!(
            error.contains(message),
            "{pointer} = {replacement}: {error}"
        );
    }
    let error = explain_json("{").unwrap_err();
    assert!(error.starts_with("invalid request:"), "{error}");
}

#[test]
fn input_size_is_bounded() {
    let fill = |pointer: &str, n: usize| {
        let mut request = minimal();
        let list = request
            .pointer_mut(pointer)
            .unwrap()
            .as_array_mut()
            .unwrap();
        *list = vec![list[0].clone(); n];
        explain(&request)
    };
    for (pointer, max) in [
        ("/sources", MAX_SOURCES),
        ("/patterns", MAX_PATTERNS),
        ("/sources/0/characteristicSets", MAX_CHARACTERISTIC_SETS),
    ] {
        assert!(fill(pointer, max).is_ok(), "{pointer} at the limit");
        let error = fill(pointer, max + 1).unwrap_err();
        assert!(error.contains(&format!("the limit is {max}")), "{error}");
    }

    let request = minimal().to_string();
    let padded = |n: usize| request.clone() + &" ".repeat(n - request.len());
    assert!(explain_json(&padded(MAX_REQUEST_BYTES)).is_ok());
    let error = explain_json(&padded(MAX_REQUEST_BYTES + 1)).unwrap_err();
    assert!(error.contains("the limit is 262144"), "{error}");
}

/// `serde_json` writes an infinite number as `null`; the page would show it as an estimate.
#[test]
fn an_overflowing_estimate_is_an_error_not_a_null() {
    let mut request = minimal();
    request["patterns"] = json!([
        ["?s", format!("<{NAME}>"), "?o"],
        ["?s", format!("<{KNOWS}>"), "?q"],
    ]);
    let source = &mut request["sources"][0];
    source["predicates"].as_array_mut().unwrap().push(json!(
        {"predicate": KNOWS, "triples": 9, "distinctSubjects": 9, "distinctObjects": 9}
    ));
    source["characteristicSets"][0]["predicates"] = json!([
        {"predicate": NAME, "avgMultiplicity": 1e200},
        {"predicate": KNOWS, "avgMultiplicity": 1e200},
    ]);
    let error = explain(&request).unwrap_err();
    assert!(error.contains("an estimate overflowed"), "{error}");
}

#[test]
fn pattern_variables_follow_sparql_syntax() {
    let mut request = minimal();
    for var in ["?cafe\u{301}", "?a·b", "?9", "?_"] {
        request["patterns"][0][0] = json!(var);
        assert!(explain(&request).is_ok(), "{var}");
    }
    for var in ["?²", "?:x", "?a-b"] {
        request["patterns"][0][0] = json!(var);
        assert!(explain(&request).is_err(), "{var}");
    }
}

#[test]
fn objects_must_use_ntriples_syntax() {
    let mut request = minimal();
    for term in ["42", "true", "\"a\nb\"", "\"a\rb\""] {
        request["patterns"][0][2] = json!(term);
        assert!(explain(&request).unwrap_err().contains("patterns[0]"));
    }
    for term in [r#""a\nb"@en--ltr"#, r#""\u0061\"b"@fr"#] {
        request["patterns"][0][2] = json!(term);
        explain(&request).unwrap();
    }
}

#[test]
fn null_is_not_an_omitted_option() {
    for key in ["requestCost", "streamThreshold", "usePredicateSelectivity"] {
        let request = with_options(&minimal(), json!({key: null}));
        assert!(explain(&request).is_err(), "{key}");
    }
}

#[test]
fn named_fields_cannot_be_supplied_positionally() {
    let request = minimal();
    let positional = json!([request["sources"], request["patterns"], {}]);
    assert!(explain(&positional).unwrap_err().contains("named fields"));
    assert!(explain(&with_options(&request, json!([1, 2, true]))).is_err());
    let mut nested = request;
    nested["sources"][0]["predicates"][0] = json!([NAME, 1, 1, 1]);
    assert!(explain(&nested).is_err());
}

#[test]
fn public_explain_accepts_the_last_byte_of_a_term() {
    let mut request = minimal();
    let literal = format!("\"{}\"", "é".repeat(1023));
    request["patterns"][0][2] = json!(literal);
    explain(&request).unwrap();
    let response = sparq_fedplan_wasm::FederationPlanner::explain(&request.to_string()).unwrap();
    let answer: Value = serde_json::from_str(&response).unwrap();
    assert_eq!(answer["selection"][0]["total"], 1.0);
    request["patterns"][0][2] = json!(format!("\"{}x\"", "é".repeat(1023)));
    assert!(explain(&request).unwrap_err().contains("2049 bytes"));
}

#[test]
fn total_cost_can_overflow_with_finite_step_cardinalities() {
    // Each join has a finite cost but their sum overflows.
    let mut request = minimal();
    let mut partitions = Vec::new();
    let mut set = Vec::new();
    let mut arms = Vec::new();
    for (i, predicate) in [NAME, KNOWS, LAT, LONG].iter().enumerate() {
        partitions.push(json!({
            "predicate": predicate, "triples": 5, "distinctSubjects": 5, "distinctObjects": 5
        }));
        set.push(json!({
            "predicate": predicate, "avgMultiplicity": if i == 0 { 2e307 } else { 1.0 }
        }));
        arms.push(json!(["?s", format!("<{predicate}>"), format!("?v{i}")]));
    }
    request["sources"][0]["predicates"] = json!(partitions);
    request["sources"][0]["characteristicSets"][0]["predicates"] = json!(set);
    request["patterns"] = json!(arms);
    assert!(explain(&request)
        .unwrap_err()
        .contains("estimate overflowed"));
}
