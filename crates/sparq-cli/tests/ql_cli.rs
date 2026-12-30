//! The QL path must rewrite the original query over the asserted store.
#![cfg(feature = "ql")]

use std::process::Command;

const BASE: &str = "
    @prefix : <urn:ex:> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    :A rdfs:subClassOf [ owl:onProperty :p ; owl:someValuesFrom owl:Thing ] .
    :a a :A .
";
const SELECT: &str = "PREFIX : <urn:ex:> SELECT ?x ?y {
    ?x :p ?z . ?y :p ?z VALUES ?y { :a } FILTER(sameTerm(?x, ?y))
}";
const ASK: &str = "PREFIX : <urn:ex:> ASK { :a :p ?z }";

fn query(extra: &str, args: &[&str], status: i32) -> (String, String) {
    let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("{}.ttl", std::thread::current().name().unwrap()));
    std::fs::write(&file, format!("{BASE}\n{extra}")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_sparq-cli"))
        .arg("query")
        .arg(&file)
        .arg("turtle")
        .args(args)
        .env("SPARQ_STORE_PROFILE", "compressed")
        .output()
        .unwrap();
    std::fs::remove_file(file).unwrap();
    let out = String::from_utf8(output.stdout).unwrap();
    let err = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(status), "{args:?} {err}");
    if status != 0 {
        assert!(out.is_empty(), "{out}");
    }
    (out, err)
}

#[test]
fn select_restores_columns_and_uses_the_usual_formats_and_timing() {
    let (out, err) = query("", &["--reason", "ql", SELECT], 0);
    assert!(out.contains("| <urn:ex:a> | <urn:ex:a> |"), "{out}");
    assert!(err.contains("pruned by absence 1"), "{err}");
    assert!(!err.contains("NOTE"), "{err}");
    for (format, expected) in [
        ("csv", "x,y\r\nurn:ex:a,urn:ex:a"),
        ("tsv", "?x\t?y\n<urn:ex:a>\t<urn:ex:a>"),
        ("ntriples", "?x\t?y\n<urn:ex:a>\t<urn:ex:a>"),
        ("xml", r#"<binding name="y"><uri>urn:ex:a</uri></binding>"#),
    ] {
        let (out, _) = query("", &[SELECT, "--reason", "ql", "--format", format], 0);
        assert!(out.contains(expected), "{format} {out}");
    }
    let (json, _) = query("", &["--format", "json", SELECT, "--reason", "QL"], 0);
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let rows = doc["results"]["bindings"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["x"]["value"], "urn:ex:a");
    assert_eq!(rows[0]["y"], rows[0]["x"]);
    let (out, _) = query("", &["--count", "--reason", "ql", SELECT], 0);
    assert!(
        out.starts_with("1 solutions in ") && out.ends_with("ms\n"),
        "{out}"
    );
}

#[test]
fn asserted_inclusions_are_checked_on_the_loaded_store() {
    let q = "PREFIX : <urn:ex:> SELECT ?x { ?x a :B }";
    for (extra, pruned) in [
        (":A rdfs:subClassOf :B . :b a :B .", 0),
        (":A rdfs:subClassOf :B . :b a :B . :a a :B .", 1),
        (":r rdfs:subPropertyOf :s . :a :r :b . :b :s :c .", 0),
        (
            ":r rdfs:subPropertyOf :s . :a :r :b ; :s :b . :b :s :c .",
            1,
        ),
    ] {
        let q = if extra.starts_with(":r") {
            "PREFIX : <urn:ex:> SELECT ?x { ?x :s ?y }"
        } else {
            q
        };
        let (out, err) = query(extra, &[q, "--reason", "ql", "--format", "tsv"], 0);
        assert!(
            out.contains("<urn:ex:a>") && out.contains("<urn:ex:b>"),
            "{out}"
        );
        assert!(err.contains(&format!("inclusion {pruned}")), "{err}");
    }
}

#[test]
fn ask_can_prune_a_disjoint_conjunction_after_checking_consistency() {
    let extra = ":A owl:disjointWith :B . :b a :B .";
    let q = "PREFIX : <urn:ex:> ASK { ?x a :A, :B }";
    let (out, err) = query(extra, &["--reason", "ql", q, "--format", "json"], 0);
    let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["boolean"], false);
    assert!(err.contains("disjointness 1"), "{err}");
}

#[test]
fn inconsistent_graph_identifies_the_axiom_and_refuses_answers() {
    let (_, err) = query(
        ":A owl:disjointWith :B . :a a :B .",
        &[ASK, "--reason", "ql"],
        1,
    );
    assert!(
        err.contains("inconsistent") && err.contains("<urn:ex:A> ⊑ ¬<urn:ex:B>"),
        "{err}"
    );
    assert!(err.contains("Every answer would follow"));
}

#[test]
fn an_unknown_verdict_gives_one_note_with_counts_and_still_answers() {
    for (extra, why, counts) in [
        (
            ":a :q \"text\"^^:opaque .",
            "unchecked literals",
            "skipped_axioms=0, unrecognised_schema=0, consistency_uncaptured=0",
        ),
        (
            ":A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :Qualified ] .
          :p a owl:FunctionalProperty . :A owl:complementOf :B .",
            "incomplete ontology capture",
            "skipped_axioms=1, unrecognised_schema=1, consistency_uncaptured=1",
        ),
        (
            ":myName a owl:DatatypeProperty ; rdfs:subPropertyOf :pref .
             :pref a owl:AnnotationProperty .",
            "incomplete ontology capture",
            "skipped_axioms=1, unrecognised_schema=0, consistency_uncaptured=0",
        ),
        (
            "[ owl:onProperty :r ; owl:someValuesFrom owl:Thing ; owl:allValuesFrom :B ]
             rdfs:subClassOf :A . :b :r :c .",
            "incomplete ontology capture",
            "skipped_axioms=1, unrecognised_schema=0, consistency_uncaptured=0",
        ),
    ] {
        let (out, err) = query(extra, &[ASK, "--reason", "ql"], 0);
        assert_eq!(out.trim(), "true");
        assert_eq!(err.matches("NOTE").count(), 1, "{err}");
        assert!(
            err.contains("consistency unknown") && err.contains(why) && err.contains(counts),
            "{err}"
        );
    }
}

#[test]
fn outside_the_gate_exits_two_with_the_reason_even_if_plain_evaluation_would_match() {
    for (q, why) in [
        ("ASK { ?x ?p ?o }", "variable predicate"),
        (
            "SELECT ?x { ?x a <http://www.w3.org/2002/07/owl#Thing> }",
            "individuals are not enumerated",
        ),
        ("ASK FROM <urn:other> { :a :p ?z }", "FROM"),
        (
            "SELECT ?x { ?x a :A FILTER NOT EXISTS { ?x a :B } }",
            "EXISTS",
        ),
        ("SELECT ?x { ?x a :A FILTER(RAND() < 0.5) }", "RAND"),
        ("SELECT ?x { { SELECT ?z { ?x :p ?z } } }", "sub-SELECT"),
        (
            "SELECT ?x { ?x a :A . { ?y a :A FILTER(BOUND(?x)) } }",
            "scope",
        ),
        (
            "ASK { ?x a <urn:ex:A> OPTIONAL { ?x <urn:ex:p> ?z } }",
            "OPTIONAL",
        ),
        (
            "CONSTRUCT { ?x a <urn:ex:B> } WHERE { ?x a <urn:ex:A> }",
            "CONSTRUCT",
        ),
    ] {
        let (_, err) = query(
            "",
            &[&format!("PREFIX : <urn:ex:> {q}"), "--reason", "ql"],
            2,
        );
        assert!(
            err.contains("out of QL rewriting scope") && err.contains(why),
            "{err}"
        );
    }
}

#[cfg(feature = "shacl")]
#[test]
fn shapes_do_not_combine_with_ql() {
    let args = ["--reason", "ql", ASK, "--shapes", "shapes.ttl"];
    let (_, err) = query("", &args, 2);
    assert!(err.contains("--shapes has no effect with --reason ql"), "{err}");
}

#[test]
fn inverse_inclusion_compares_swapped_pairs_in_the_store() {
    let q = "PREFIX : <urn:ex:> SELECT ?x ?y { { ?x :r ?y } UNION { ?y :s ?x } }";
    for (data, pruned, expected) in [
        (":a :r :b . :b :s :a .", 1, vec!["<urn:ex:a>\t<urn:ex:b>"]),
        (
            ":a :r :b ; :s :b .",
            0,
            vec!["<urn:ex:a>\t<urn:ex:b>", "<urn:ex:b>\t<urn:ex:a>"],
        ),
    ] {
        let (out, err) = query(data, &[q, "--reason", "ql", "--format", "tsv"], 0);
        let mut rows: Vec<_> = out.lines().skip(1).collect();
        rows.sort_unstable();
        assert_eq!(rows, expected);
        assert!(err.contains(&format!("inclusion {pruned}")), "{err}");
    }
}

#[test]
fn oversized_rewriting_reports_the_limit_without_returning_partial_results() {
    use std::fmt::Write;
    let mut ontology = String::new();
    for i in 0..47 {
        for class in ["B", "C", "D"] {
            writeln!(ontology, ":{class}{i} rdfs:subClassOf :{class} .").unwrap();
        }
    }
    let q = "PREFIX : <urn:ex:> ASK { :a a :B, :C, :D }";
    let (_, err) = query(&ontology, &[q, "--reason", "ql"], 2);
    assert!(err.contains("100000 distinct CQs"), "{err}");
}

#[test]
fn oversized_violation_query_warns_and_still_answers() {
    use std::fmt::Write;
    let mut ontology = String::from(":B owl:disjointWith :C .\n");
    for i in 0..316 {
        writeln!(
            ontology,
            ":B{i} rdfs:subClassOf :B . :C{i} rdfs:subClassOf :C ."
        )
        .unwrap();
    }
    let (out, err) = query(&ontology, &[ASK, "--reason", "ql"], 0);
    assert_eq!(out.trim(), "true");
    assert_eq!(err.matches("NOTE").count(), 1);
    assert!(
        err.contains("violation query exceeded the QL rewriting limit"),
        "{err}"
    );
}
