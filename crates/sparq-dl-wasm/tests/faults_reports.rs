use sparq_dl_wasm::{check_owl_dl, check_owl_dl_json, OwlDlSession};

const CLASSES: &str = r#"
    @prefix : <urn:ex:> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    :A a owl:Class . :B a owl:Class . :A owl:disjointWith :B .
"#;

#[test]
fn fresh_labels_avoid_both_documents() {
    let tbox = format!("{CLASSES} _:x a :A . _:x_0 a :A . _:x_1 a :A .");
    let abox = "@prefix : <urn:ex:> . _:x a :B . _:x_2 a :A .";
    let out = check_owl_dl_json(&tbox, Some(abox), "turtle", None).unwrap();
    assert!(out.contains(r#""consistent":true"#), "{out}");
}

#[test]
fn exports_check_both_documents_and_report_reuse() {
    let abox = "@prefix : <urn:ex:> . :x a :A, :B .";
    let opts = r#"{"justifications":true}"#;
    let out = check_owl_dl(CLASSES, Some(abox.into()), "turtle", Some(opts.into())).unwrap();
    assert!(out.contains(r#""consistent":false"#), "{out}");
    assert!(out.contains(r#""inconsistency":{"triples":["#), "{out}");

    let mut session = OwlDlSession::new();
    for reuse in ["none", "identical"] {
        let report = session
            .check(CLASSES, Some(abox.into()), "turtle", Some(opts.into()))
            .unwrap();
        assert!(report.contains(r#""consistent":false"#), "{report}");
        assert!(
            report.contains(&format!(r#""reuse":"{reuse}""#)),
            "{report}"
        );
    }
}

#[test]
fn each_impossible_class_has_its_own_proof() {
    let tbox = format!(
        "{CLASSES}
         @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
         :X a owl:Class ; rdfs:subClassOf :A, :B .
         :Y a owl:Class ; rdfs:subClassOf :A, :B ."
    );
    let out = check_owl_dl_json(&tbox, None, "turtle", Some(r#"{"justifications":true}"#)).unwrap();
    let proofs = out.split_once(r#""justifications":"#).unwrap().1;
    assert!(
        proofs.contains(r#""unsatisfiable":[{"classIri":"#),
        "{proofs}"
    );
    assert!(proofs.contains(r#"},{"classIri":"#), "{proofs}");
    for class in ["urn:ex:X", "urn:ex:Y"] {
        assert!(proofs.contains(&format!(r#""classIri":"{class}""#)));
    }
}

#[test]
fn missing_import_can_also_leave_declarations_unchecked() {
    let tbox = format!(
        "{CLASSES}
         :o a owl:Ontology ; owl:imports :other .
         :x a :Undeclared ."
    );
    let out = check_owl_dl_json(&tbox, None, "turtle", None).unwrap();
    assert!(out.contains(r#""unchecked":[{"rule":"#), "{out}");
    assert!(out.contains(r#"},{"rule":"#), "{out}");
    assert!(out.contains("declarations"), "{out}");
    assert!(out.contains("owl:imports"), "{out}");
}
