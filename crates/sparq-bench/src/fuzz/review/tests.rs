use super::*;
use serde_json::{json, Value};

fn registry() -> Value {
    serde_json::from_str(&std::fs::read_to_string(DEFAULT_PATH).unwrap()).unwrap()
}

#[test]
fn committed_allowlist_enables_exactly_the_adjudicated_classes() {
    let allow = DivergenceAllowlist::from_json(&registry().to_string(), "test").unwrap();
    for class in CLASSES {
        assert!(allow.contains(class));
    }
    for entry in registry()["classes"].as_array().unwrap() {
        assert!(entry["bead"].as_str().unwrap().starts_with("sq-"));
    }
}

#[test]
fn class_without_recogniser_and_recogniser_without_class_are_startup_errors() {
    let mut doc = registry();
    doc["classes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"unknown"}));
    assert!(DivergenceAllowlist::from_json(&doc.to_string(), "test")
        .err()
        .unwrap()
        .contains("no recogniser"));
    let mut doc = registry();
    doc["classes"].as_array_mut().unwrap().remove(0);
    assert!(DivergenceAllowlist::from_json(&doc.to_string(), "test")
        .err()
        .unwrap()
        .contains("no class"));
}

#[test]
fn missing_adjudication_bad_metadata_and_duplicate_classes_are_errors() {
    for bad in ["not json", "{}", r#"{"classes":[]}"#] {
        assert!(DivergenceAllowlist::from_json(bad, "test").is_err());
    }
    for (k, v) in [
        ("spec", json!("")),
        ("adjudication", Value::Null),
        ("engines", json!(["jena"])),
        ("kind", json!("spec-ambiguity")),
        ("upstream", json!(false)),
    ] {
        let mut doc = registry();
        doc["classes"][0][k] = v;
        assert!(
            DivergenceAllowlist::from_json(&doc.to_string(), "test").is_err(),
            "{k}"
        );
    }
    let mut doc = registry();
    doc["classes"][1] = doc["classes"][0].clone();
    assert!(DivergenceAllowlist::from_json(&doc.to_string(), "test").is_err());
}

#[test]
fn rederivation_respects_projection_join_and_multiplicity() {
    let data = r#"@prefix ex: <http://ex/> .
    ex:a ex:val 1, "s" . ex:a ex:name "a", "b" .
    ex:b ex:val 3 . ex:c ex:val 2 . ex:c ex:name "c" ."#;
    let q =
        "PREFIX ex: <http://ex/>\nSELECT ?s WHERE { ?s ex:val ?v . ?s ex:name ?n FILTER(?v != 2) }";
    let m = derive(data, q).unwrap();
    assert_eq!(m.class, Some(Class::CrossFamily));
    assert_eq!(m.expected.rows.len(), 2);
    assert_eq!(m.alternative.rows.len(), 4);
    assert!(m
        .expected
        .rows
        .iter()
        .all(|r| r.len() == 1 && term_equal_rdf(&r["s"], &Term::Iri("http://ex/a".into()))));
    let m = derive(data, &q.replace("SELECT ?s", "SELECT *")).unwrap();
    assert_eq!(m.expected.vars, ["s", "v", "n"]);
    assert!(m.alternative.rows.iter().all(|r| r.len() == 3));
    assert!(derive(data, &format!("{q} LIMIT 1")).is_none());
    assert!(derive(data, &q.replace("FILTER", "FILTER(?v > 0) FILTER")).is_none());
}

#[test]
fn bnode_iri_detector_is_narrow() {
    let data = r#"@prefix ex: <http://ex/> . ex:n0 ex:val _:b0 . ex:n1 ex:val "s1" ."#;
    let q = "PREFIX ex: <http://ex/>\nSELECT ?s WHERE { ?s ex:val ?v FILTER(?v != ex:n0) }";
    let models = derive(data, q).unwrap();
    assert_eq!(models.class, Some(Class::BnodeIri));
    assert_eq!(models.expected.rows.len(), 2);
    assert_eq!(models.alternative.rows.len(), 1);
    let expected = Answer::Solutions(models.expected);
    let alternative = Answer::Solutions(models.alternative);
    let allow = DivergenceAllowlist::load().unwrap();
    for (a, correct) in [(&expected, true), (&alternative, false)] {
        let r = allow
            .recognise(data, q, a, &[("qlever", &alternative), ("jena", &expected)])
            .unwrap();
        assert_eq!(
            r,
            Review {
                class: Class::BnodeIri,
                correct
            }
        );
    }
    assert!(allow
        .recognise(data, q, &expected, &[("jena", &alternative)])
        .is_none());
    assert!(derive(data, &q.replace("ex:n0", "\"s2\""))
        .unwrap()
        .class
        .is_none());
    assert!(derive(data, &q.replace("!= ex:n0", "> 3")).is_none());
}
