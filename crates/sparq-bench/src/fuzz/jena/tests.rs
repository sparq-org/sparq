use super::*;
use crate::fuzz::oracle::Oxigraph;
use sparq_difftest::answer::Compared;

// Each child gets a fresh counter. Its first line must be the startup probe.
fn fake() -> Jena {
    let mut command = Command::new("python3");
    command.args([
        "-u",
        "-c",
        r#"
import json, sys, time
for i, line in enumerate(sys.stdin):
    req = json.loads(line)
    n, data = req["id"], req["data"]
    if i == 0:
        assert req["query"] == "ASK {}"
    if data == "die":
        sys.exit(9)
    if data == "late":
        time.sleep(0.4)
    if data == "bad":
        print("garbage")
    elif data == "old-id":
        print(json.dumps({"id": n-1, "boolean": True}))
    elif data == "unsupported":
        print(json.dumps({"id": n, "unsupported": "syntax"}))
    elif data == "fresh":
        print(json.dumps({"id": n, "boolean": i != 1 or n != 3}))
    elif data == "same-process":
        print(json.dumps({"id": n, "boolean": i == 2}))
    elif data == "path-case":
        original = req["query"] == "ASK { GRAPH ?g { ?s ?p ?o } }"
        print(json.dumps({"id": n, "boolean": original and req["named"] == "urn:paths"}))
    else:
        print(json.dumps({"id": n, "boolean": True}))
"#,
    ]);
    Jena::start(command).unwrap()
}

#[test]
fn path_worker_receives_its_query_and_graph_name() {
    let case = Case {
        data: "path-case".into(),
        query: "ASK { GRAPH ?g { ?s ?p ?o } }".into(),
        jena: None,
        oxigraph: Some("ASK {}".into()),
        named: Some("urn:paths"),
    };
    let mut jena = fake();
    assert!(matches!(jena.eval_case(&case), Ok(Answer::Boolean(true))));
    let alternate = Case {
        jena: Some(case.query.clone()),
        query: "ASK {}".into(),
        ..case
    };
    assert!(matches!(
        jena.eval_case(&alternate),
        Ok(Answer::Boolean(true))
    ));
}

#[test]
fn late_reply_on_a_live_pipe_cannot_answer_the_next_request() {
    let mut jena = fake();
    // Bypass the automatic restart to force the stale line through the id guard.
    assert!(matches!(
        jena.request("late", "ASK {}", None, Duration::from_millis(50)),
        Err(OracleError::Failed(e)) if e.contains("timed out")
    ));
    assert!(matches!(
        jena.request("", "ASK {}", None, TIMEOUT),
        Err(OracleError::Failed(e)) if e.contains("expected Jena id 2, got 1")
    ));
}

#[test]
fn timeout_discards_late_reply_and_keeps_ids_across_restarts() {
    let mut jena = fake();
    jena.timeout = Duration::from_millis(100);
    assert!(
        matches!(jena.eval("late","ASK {}"), Err(OracleError::Failed(e)) if e.contains("timed out"))
    );
    jena.timeout = TIMEOUT;
    // id 0 probe, 1 timed out, 2 new probe, 3 fresh. The late answer was true.
    assert!(matches!(
        jena.eval("fresh", "ASK {}"),
        Ok(Answer::Boolean(false))
    ));
    assert!(
        matches!(jena.eval("old-id","ASK {}"), Err(OracleError::Failed(e)) if e.contains("expected Jena id"))
    );
}

#[test]
fn dead_jvm_is_a_failure_and_restart_budget_is_per_run() {
    let mut jena = fake();
    for _ in 0..3 {
        assert!(!jena.exhausted());
        assert!(matches!(
            jena.eval("die", "ASK {}"),
            Err(OracleError::Failed(_))
        ));
    }
    assert!(jena.exhausted());
    assert!(
        matches!(jena.eval("","ASK {}"), Err(OracleError::Failed(e)) if e.contains("restart limit"))
    );
}

#[test]
fn unsupported_is_local_but_malformed_replies_fail() {
    let mut jena = fake();
    assert!(
        matches!(jena.eval("unsupported","ASK {}"), Err(OracleError::Unsupported(s)) if s == "syntax")
    );
    assert!(matches!(
        jena.eval("same-process", "ASK {}"),
        Ok(Answer::Boolean(true))
    ));
    assert!(matches!(
        jena.eval("bad", "ASK {}"),
        Err(OracleError::Failed(_))
    ));
    for (form, line) in [
        (Form::Ask, r#"{"id":2,"failed":"crash"}"#),
        (Form::Ask, r#"{"id":2,"unsupported":""}"#),
        (Form::Ask, r#"{"id":2,"boolean":false,"failed":"oops"}"#),
        (Form::Ask, r#"{"id":2,"boolean":1}"#),
        (Form::Select, r#"{"id":2,"solutions":{"boolean":true}}"#),
        (
            Form::Select,
            r#"{"id":2,"solutions":{"results":{"bindings":[]}}}"#,
        ),
        (Form::Graph, r#"{"id":2,"boolean":true}"#),
        (Form::Graph, r#"{"id":2,"graph":[[]]}"#),
        (
            Form::Graph,
            r#"{"id":2,"graph":[[{"type":"literal","value":"s"},{"type":"uri","value":"urn:p"},{"type":"literal","value":"o"}]]}"#,
        ),
    ] {
        assert!(
            matches!(
                decode(line.as_bytes(), 2, form),
                Err(OracleError::Failed(_))
            ),
            "{line}"
        );
    }
}

#[test]
fn valid_wire_answers_preserve_terms_projection_and_duplicates() {
    let select = br#"{"id":7,"solutions":{"head":{"vars":["x","y"]},"results":{"bindings":[
        {"x":{"type":"literal","value":"07","datatype":"http://www.w3.org/2001/XMLSchema#int"}},
        {"x":{"type":"literal","value":"07","datatype":"http://www.w3.org/2001/XMLSchema#int"}}
    ]}}}"#;
    let answer = decode(select, 7, Form::Select).unwrap();
    let reference = Oxigraph
        .eval(
            "",
            "SELECT ?x ?y WHERE { VALUES ?x {7 7} OPTIONAL { ?y ?p ?o } }",
        )
        .unwrap();
    assert_eq!(
        answer.compare(&reference, &[], false),
        Ok(Compared::Multiset)
    );
    let graph = br#"{"id":8,"graph":[[{"type":"bnode","value":"local"},{"type":"uri","value":"urn:p"},{"type":"literal","value":"hello","xml:lang":"EN"}]]}"#;
    let answer = decode(graph, 8, Form::Graph).unwrap();
    let reference = Oxigraph
        .eval("", r#"CONSTRUCT { [] <urn:p> "hello"@en } WHERE {}"#)
        .unwrap();
    assert_eq!(
        answer.compare(&reference, &[], false),
        Ok(Compared::GraphIsomorphic)
    );
}

#[test]
#[ignore = "requires java and JENA_HOME with Apache Jena"]
fn real_jena_uses_new_datasets_and_strict_sparql() {
    let mut jena = Jena::new().unwrap();
    let data = r#"<urn:x> <urn:p> 4 . <urn:y> <urn:p> "ok" ."#;
    let named = Case {
        data: data.into(),
        query: "ASK { GRAPH <urn:paths> { ?s ?p ?o } FILTER NOT EXISTS { ?s ?p ?o } }".into(),
        oxigraph: None,
        jena: None,
        named: Some("urn:paths"),
    };
    assert!(matches!(jena.eval_case(&named), Ok(Answer::Boolean(true))));
    assert!(matches!(
        jena.eval(data, &named.query),
        Ok(Answer::Boolean(false))
    ));
    for (data, query) in [
        (data, "SELECT * WHERE { ?s ?p ?o }"),
        (data, "ASK { ?s ?p ?o }"),
        ("", "ASK { ?s ?p ?o }"),
        (data, "CONSTRUCT { [] <urn:p> ?o } WHERE { ?s ?p ?o }"),
        (data, "DESCRIBE <urn:x>"),
    ] {
        let observed = jena.eval(data, query).unwrap();
        let reference = Oxigraph.eval(data, query).unwrap();
        assert!(observed.compare(&reference, &[], false).is_ok(), "{query}");
    }
    let q = r#"SELECT ?s WHERE { ?s <urn:p> ?v FILTER(?v != "foo") }"#;
    let strict = jena.eval(data, q).unwrap();
    let expected = Oxigraph
        .eval("", "SELECT ?s WHERE { VALUES ?s { <urn:y> } }")
        .unwrap();
    assert_eq!(
        strict.compare(&expected, &[], false),
        Ok(Compared::Multiset)
    );
    assert_eq!(jena.restarts, 0);
}
