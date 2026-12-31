//! SPARQL-RL rules where the result shows how one part of a rule is read: paths, blank
//! nodes, aggregates, the scope of a variable, which rule depends on which, and limits.
#![cfg(feature = "sparql-rl")]

use oxrdf::{Literal, Term, Triple};
use sparq_core::Graph;
use sparq_shacl::sparql_rl::{
    check_well_formed, infer, infer_with_limits, stratify, Limits, RuleErrorKind,
};

const BASE: &str = "http://example.org/rules.srl";
const PREFIX: &str = "PREFIX : <urn:>";

fn graph(text: &str) -> Graph {
    Graph::load_str(&format!("@prefix : <urn:> . {text}"), "turtle").unwrap()
}

fn sorted(triples: impl IntoIterator<Item = Triple>) -> Vec<String> {
    let mut lines: Vec<_> = triples.into_iter().map(|t| t.to_string()).collect();
    lines.sort();
    lines
}

/// The triples that `rules` add to `data` are exactly those of `expected`.
#[track_caller]
fn adds(data: &str, rules: &str, expected: &str) {
    let inferred = infer(&graph(data), &format!("{PREFIX} {rules}"), BASE).unwrap();
    let expected = sparq_shacl::view::GraphView::new(&graph(expected))
        .triples(None, None, None)
        .into_iter()
        .map(|[s, p, o]| format!("{s} {p} {o}"))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(sorted(inferred), Vec::from_iter(expected), "{rules}");
}

fn levels(rules: &str) -> Vec<usize> {
    stratify(&format!("{PREFIX} {rules}"), BASE).unwrap_or_else(|e| panic!("{rules}: {e}"))
}

/// `rules` need a fact to be complete before they produce it.
#[track_caller]
fn closed_cycle(rules: &str) {
    let error = stratify(&format!("{PREFIX} {rules}"), BASE).expect_err(rules);
    assert_eq!(error.kind, RuleErrorKind::Stratification, "{rules}");
}

#[track_caller]
fn scoped(body: &str) {
    check_well_formed(&format!("{PREFIX} RULE {{}} WHERE {{ {body} }}"), BASE)
        .unwrap_or_else(|e| panic!("{body}: {e}"));
}

#[track_caller]
fn unscoped(body: &str) {
    let rules = format!("{PREFIX} RULE {{}} WHERE {{ {body} }}");
    let error = check_well_formed(&rules, BASE).expect_err(body);
    assert_eq!(error.kind, RuleErrorKind::WellFormedness, "{body}");
}

// ---- paths and blank nodes in a body ----

#[test]
fn a_body_follows_sequence_and_inverse_paths() {
    let data = ":a :p :b . :b :q :c . :d :r :c .";
    adds(
        data,
        "RULE { ?x :out ?y } WHERE { ?x :p/:q ?y }",
        ":a :out :c .",
    );
    adds(
        data,
        "RULE { ?x :out ?y } WHERE { ?x ^:p ?y }",
        ":b :out :a .",
    );
    adds(
        data,
        "RULE { ?x :out ?y } WHERE { ?x :p/:q/^:r ?y }",
        ":a :out :d .",
    );
    adds(
        data,
        "RULE { ?x :out ?y } WHERE { ?x ^(:p/:q) ?y }",
        ":c :out :a .",
    );
    // The path stands between two other patterns of its block.
    adds(
        ":a :type 1 ; :p :b . :b :q :c . :c :type 2 . :x :type 1 ; :p :y . :y :q :z .",
        "RULE { ?x :out ?y } WHERE { ?x :type 1 . ?x :p/:q ?y . ?y :type 2 }",
        ":a :out :c .",
    );
}

#[test]
fn a_blank_node_in_a_body_matches_every_term() {
    let data = ":a :p 1 . :b :q :c . :d :r <<(:e :p 1)>> .";
    adds(data, "RULE { ?x :out 1 } WHERE { ?x :p [] }", ":a :out 1 .");
    adds(data, "RULE { ?y :out 1 } WHERE { [] :q ?y }", ":c :out 1 .");
    adds(
        data,
        "RULE { ?x :out 1 } WHERE { ?x :r <<([] :p 1)>> }",
        ":d :out 1 .",
    );
    // So a rule waits for every rule that writes something the blank node can match.
    closed_cycle("RULE { ?s :p 1 } WHERE { ?s :q 1 NOT { ?s :p [] } }");
    closed_cycle("RULE { ?s :p :o } WHERE { ?s :q 1 NOT { [] :p :o } }");
    closed_cycle("RULE { :a :p <<(:b :r 1)>> } WHERE { NOT { :a :p <<([] :r 1)>> } }");
    closed_cycle("RULE { :a :p <<(:b :r 1)>> } WHERE { NOT { :a :p <<(:b :r [])>> } }");
}

#[test]
fn a_rule_runs_again_for_facts_that_a_later_rule_adds() {
    for (body, fact) in [
        ("?x :p []", ":a :p 1"),
        ("?x :p/:q 1", ":a :p :b . :b :q 1"),
        ("1 ^:p ?x", ":a :p 1"),
        ("?x :p <<([] :q 1)>>", ":a :p <<(:b :q 1)>>"),
    ] {
        adds(
            "",
            &format!("RULE {{ ?x :out 1 }} WHERE {{ {body} }} RULE {{ {fact} }} WHERE {{}}"),
            &format!(":a :out 1 . {fact} ."),
        );
    }
}

// ---- aggregates and expressions ----

#[test]
fn a_group_counts_sums_and_finds_the_least_and_the_greatest() {
    let data = ":a :p 3, 5, 7 ; :q :x, :y . :r :v :x, :y . :s :v :x .";
    for (aggregate, value) in [
        ("COUNT(?v)", 3),
        ("MIN(?v)", 3),
        ("MAX(?v)", 7),
        ("SUM(?v)", 15),
        ("count(*)", 3),
        ("max(?v)", 7),
    ] {
        adds(
            data,
            &format!("RULE {{ :a :out ?n }} WHERE {{ GROUP {{ :a :p ?v }} [?n := {aggregate}] }}"),
            &format!(":a :out {value} ."),
        );
    }
    for (aggregate, value) in [("COUNT(?v)", 3), ("COUNT(DISTINCT ?v)", 2)] {
        adds(
            data,
            &format!("RULE {{ :a :out ?n }} WHERE {{ GROUP {{ ?s :v ?v }} [?n := {aggregate}] }}"),
            &format!(":a :out {value} ."),
        );
    }
}

/// The clock counts whole seconds, so the rules run until a new second has begun.
#[test]
fn every_rule_reads_the_same_clock() {
    let rules = "RULE { :a :first ?t } WHERE { SET(?t := NOW()) }
                 RULE { :a :pairs ?n } WHERE { GROUP { ?s :p ?x . ?y :p ?z } [?n := COUNT(*)] }
                 RULE { :a :last ?t } WHERE { SET(?t := NOW()) }";
    let data: String = (0..100).map(|i| format!(":n{i} :p {i} . ")).collect();
    let data = graph(&data);
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_millis(1_100) {
        let out = infer(&data, &format!("{PREFIX} {rules}"), BASE).unwrap();
        let at = |name: &str| {
            let predicate = format!("urn:{name}");
            let found = out.iter().find(|t| t.predicate.as_str() == predicate);
            found.unwrap().object.clone()
        };
        assert_eq!(at("first"), at("last"));
        let Term::Literal(now) = at("first") else {
            panic!("{}", at("first"))
        };
        assert_eq!(now.datatype(), oxrdf::vocab::xsd::DATE_TIME);
        assert!(sparq_shacl::is_well_formed_literal(&now), "{now}");
    }
}

#[test]
fn a_step_sees_solutions_with_and_without_blank_nodes() {
    let data = graph("_:x :p 1 . _:y :p 2 . :a :p 3 . :b :p 4 .");
    let rules = "RULE { :sum :of ?w } WHERE { ?s :p ?v FILTER(?v > 0) SET(?w := ?v * 10) }";
    let out = infer(&data, &format!("{PREFIX} {rules}"), BASE).unwrap();
    let values: std::collections::BTreeSet<_> = out
        .iter()
        .map(|t| t.object.clone())
        .map(|t| t.to_string())
        .collect();
    let expected = [10, 20, 30, 40].map(|n| Term::from(Literal::from(n)).to_string());
    assert_eq!(values, expected.into());
}

#[test]
fn only_version_1_2_is_supported() {
    let rule = "RULE { :a :b :c } WHERE {}";
    adds("", &format!("VERSION \"1.2\" {rule}"), ":a :b :c .");
    let rules = format!("{PREFIX} VERSION \"1.1\" {rule}");
    let error = infer(&graph(""), &rules, BASE).unwrap_err();
    assert_eq!(error.kind, RuleErrorKind::Evaluation);
    assert!(error.to_string().contains("version"), "{error}");
}

// ---- which names a step may use ----

#[test]
fn an_assignment_needs_a_name_that_is_new() {
    scoped("?s :p ?o SET(?x := 1)");
    unscoped("?s :p ?o SET(?o := 1)");
    // Used inside NOT, so no longer new after it.
    unscoped("?s :p ?o NOT { ?s :q ?x } SET(?x := 1)");
    scoped("?s :p ?o NOT { ?s :q ?x } SET(?y := 1)");
}

#[test]
fn an_aggregate_needs_a_name_that_is_new() {
    scoped("GROUP { ?s :p ?o } [?n := COUNT(*)]");
    unscoped("?n :p 1 GROUP { ?s :p ?o } [?n := COUNT(*)]");
    unscoped("NOT { ?n :p 1 } GROUP { ?s :p ?o } [?n := COUNT(*)]");
    unscoped("GROUP { ?s :p ?o } [?o := COUNT(*)]");
    unscoped("GROUP { ?s :p ?o } [?n := COUNT(*), ?n := MAX(?o)]");
}

#[test]
fn only_the_keys_and_results_of_a_group_can_be_used_after_it() {
    scoped("GROUP BY ?s { ?s :p ?o } [?n := COUNT(*)] ?s :q ?n");
    scoped("GROUP BY ?s { ?s :p ?o } [] ?s :q ?other");
    unscoped("GROUP BY ?s { ?s :p ?o } [] ?s :q ?o");
    unscoped("?x :r 1 GROUP BY ?s { ?s :p ?o } [] SET(?o := 1)");
    unscoped("?x :r 1 GROUP { ?x :p ?o } [?n := COUNT(*)]");
    unscoped("GROUP BY ?missing { ?s :p ?o } []");
}

// ---- which rule depends on which ----

#[test]
fn a_group_and_a_negation_wait_for_the_rules_they_read() {
    let write = "RULE { ?s :p ?o } WHERE { ?s :q ?o }";
    for (read, level) in [
        (
            "RULE { ?s :n ?n } WHERE { GROUP BY ?s { ?s :p ?o } [?n := COUNT(*)] }",
            1,
        ),
        ("RULE { ?s :n 1 } WHERE { ?s :r 1 NOT { ?s :p 1 } }", 1),
        ("RULE { ?s :n ?x } WHERE { ?s :p ?o SET(?x := ?o + 1) }", 1),
        ("RULE { [] :n ?o } WHERE { ?s :p ?o }", 1),
        ("RULE { ?s :n <<(?s :p ?o)>> } WHERE { ?s :p ?o }", 1),
        ("RULE { ?s :n <<([] :r 1)>> } WHERE { ?s :p ?o }", 1),
        ("RULE { ?s :n <<(:a :r [])>> } WHERE { ?s :p ?o }", 1),
        ("RULE { ?s :n <<(:a :r 1)>> } WHERE { ?s :p ?o }", 0),
        ("RULE { ?s :n 1 } WHERE { ?s :p ?o }", 0),
        (
            "RULE { ?s :n 1 } WHERE GROUND { ?s :p ?o NOT { ?s :p 1 } }",
            0,
        ),
        (
            "RULE { ?s :n 1 } WHERE { ?s :r 1 NOT GROUND { ?s :p 1 } }",
            0,
        ),
        (
            "RULE { ?s :n ?n } WHERE { GROUP BY ?s { ?s :other ?o } [?n := COUNT(*)] }",
            0,
        ),
    ] {
        assert_eq!(levels(&format!("{read} {write}")), [level, 0], "{read}");
    }
    // One of the two triples of a head is enough, and both together as well.
    for head in [
        "?s :p 1 . ?s :q 1",
        "?s :q 1 . ?s :p 1",
        "?s :p 1 . ?s :p 2",
    ] {
        let rules = format!(
            "RULE {{ ?s :n 1 }} WHERE {{ ?s :r 1 NOT {{ ?s :p ?o }} }} RULE {{ {head} }} WHERE {{ ?s :r 1 }}"
        );
        assert_eq!(levels(&rules), [1, 0], "{head}");
    }
    closed_cycle("RULE { ?s :p ?n } WHERE { GROUP BY ?s { ?s :p ?o } [?n := COUNT(*)] }");
    closed_cycle("RULE { [] :p ?o } WHERE { ?s :p ?o }");
}

/// Whether the rule `{ head }`, which runs unless `{ pattern }` holds, can make it hold.
fn meets(head: &str, pattern: &str) -> bool {
    let rules =
        format!("{PREFIX} RULE {{ {head} }} WHERE {{ ?x :is <<(?x ?z ?y)>> NOT {{ {pattern} }} }}");
    match stratify(&rules, BASE) {
        Ok(_) => false,
        Err(e) if e.kind == RuleErrorKind::Stratification => true,
        Err(e) => panic!("{rules}: {e}"),
    }
}

#[test]
fn a_rule_depends_on_a_head_that_can_write_what_it_reads() {
    for (head, pattern) in [
        ("?x :p ?x", "?v :p ?v"),
        ("?x :p ?y", "?v :p ?v"),
        ("?x ?z 1", "?a ?b 1"),
        ("?x ?z 1", ":a ?b ?c"),
        ("?x ?z 1", ":a :b 1"),
        ("[] :p 1", "?v :p ?w"),
        ("[] :p ?x", "?v :p ?v"),
        ("?x :p <<(?x :r 1)>>", "?v :p <<(?w :r ?u)>>"),
        ("?x :p <<(?x :r 1)>>", "?v :p <<(?v :r 1)>>"),
        ("?x :p <<(?x :r 1)>>", ":a :p <<(:a :r 1)>>"),
        ("?x :p <<(?x :r 1)>>", "?v :p ?w"),
        ("?x :p ?y", "?v :p <<(:a :r 1)>>"),
        (
            "?x :p <<(?y :r <<(?x :r 1)>>)>>",
            "?v :p <<(?w :r <<(?u :r 1)>>)>>",
        ),
    ] {
        assert!(
            meets(head, pattern),
            "{{ {head} }} can write {{ {pattern} }}"
        );
    }
}

#[test]
fn a_rule_does_not_depend_on_a_head_that_can_never_write_what_it_reads() {
    for (head, pattern) in [
        ("?x :p 1", "?v :q 1"),
        ("?x :p 1", "?v :p 2"),
        (":a :p :b", "?v :p ?v"),
        // A new blank node is no IRI, no literal and no triple term.
        ("[] :p 1", ":a :p 1"),
        ("?x :p []", "?v :p 1"),
        ("?x :p []", "?v :p <<(?w :r 1)>>"),
        // A literal or a triple term is no subject, and no blank node is a predicate.
        ("?x :p 1", "?v ?w ?v"),
        ("?x :p <<(:a :r 1)>>", "?v :p ?v"),
        ("[] ?z 1", "?v ?v 1"),
        // The same holds inside a triple term.
        ("?x :p <<(?y :r 1)>>", "?v :p <<(?w :r 2)>>"),
        ("?x :p <<(?y :r 1)>>", "?v :p <<(?w :s 1)>>"),
        ("?x :p <<(?y :r 1)>>", "?v :p <<(?w :r ?w)>>"),
        ("?x :p <<(?y :r 1)>>", "?v :p :a"),
        // No term contains itself.
        ("?x :p <<(?x :r 1)>>", "?v :p ?v"),
        ("?x :p <<(:a :r ?x)>>", "?v :p ?v"),
        ("?x :p <<(?y :r <<(?x :r 1)>>)>>", "?v :p ?v"),
    ] {
        assert!(
            !meets(head, pattern),
            "{{ {head} }} never writes {{ {pattern} }}"
        );
    }
}

#[test]
fn a_new_fact_is_found_after_facts_from_data_and_rules_that_run_once() {
    adds(
        ":a :gate 1 . :b :gate 1 .",
        "DATA { :a :zero 0 . :b :zero 0 }
         RULE { ?s :once ?x } WHERE { ?s :gate ?o SET(?x := ?o + 1) }
         RULE { ?s :out ?p } WHERE { ?s :gate 1 FILTER(isIRI(?s)) ?s ?p :value }
         RULE { :a :one :value } WHERE {}
         RULE { :b :two :value } WHERE {}",
        ":a :zero 0 ; :once 2 ; :one :value ; :out :one .
         :b :zero 0 ; :once 2 ; :two :value ; :out :two .",
    );
}

// ---- limits ----

/// The message with which `rules` stop, or the number of triples they add.
fn limited(data: &str, rules: &str, limits: Limits) -> Result<usize, String> {
    match infer_with_limits(&graph(data), &format!("{PREFIX} {rules}"), BASE, &limits) {
        Ok(triples) => Ok(triples.len()),
        Err(e) => {
            assert_eq!(e.kind, RuleErrorKind::Limit, "{e}");
            Err(e.to_string())
        }
    }
}

#[test]
fn a_limit_allows_exactly_as_much_as_it_says() {
    let rules = "RULE { ?s :q ?o } WHERE { ?s :p ?o }";
    let (data, bytes) = (
        ":a :p 1, 2 .",
        "<urn:a> <urn:q> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer>".len(),
    );
    for (limit, message) in [
        (
            (|n| Limits {
                max_dependency_checks: n,
                ..Limits::default()
            }) as fn(usize) -> Limits,
            "Dependency",
        ),
        (
            |n| Limits {
                max_rules: n,
                ..Limits::default()
            },
            "Rule",
        ),
    ] {
        assert_eq!(limited(data, rules, limit(1)), Ok(2));
        assert!(limited(data, rules, limit(0))
            .unwrap_err()
            .contains(message));
    }
    for (limit, enough, message) in [
        (
            (|n| Limits {
                max_inferred_bytes: n,
                ..Limits::default()
            }) as fn(usize) -> Limits,
            2 * bytes,
            "Inferred byte",
        ),
        (
            |n| Limits {
                max_inferred_triples: n,
                ..Limits::default()
            },
            2,
            "Inferred triple",
        ),
        (
            |n| Limits {
                max_construct_triples: n,
                ..Limits::default()
            },
            2,
            "Template instance",
        ),
    ] {
        assert_eq!(limited(data, rules, limit(enough)), Ok(2));
        assert!(limited(data, rules, limit(enough - 1))
            .unwrap_err()
            .contains(message));
    }
}

#[test]
fn the_solutions_of_all_groups_count_together() {
    let (data, group) = (":a :p 1, 2 . :b :q 1, 2 .", |by: &str| {
        format!(
            "RULE {{ :a :out ?o }} WHERE {{ :a :p ?o GROUP {by} {{ ?s :q ?v }} [?n := COUNT(*)] }}"
        )
    });
    let run = |by: &str, max_rows| {
        limited(
            data,
            &group(by),
            Limits {
                max_rows,
                ..Limits::default()
            },
        )
    };
    // One solution for each of the two outer ones, then two for each.
    assert_eq!(run("", 2), Ok(2));
    assert_eq!(run("BY ?v", 4), Ok(2));
    assert_eq!(run("BY ?v", 3).unwrap_err(), "Solution row budget exceeded");
}

#[test]
fn rules_stop_at_their_deadline() {
    let limits = || Limits {
        timeout: std::time::Duration::ZERO,
        ..Limits::default()
    };
    let error = limited("", "RULE { :a :b :c } WHERE {}", limits()).unwrap_err();
    assert_eq!(error, "Inference deadline exceeded");
}

/// The least `max_construct_bytes` with which one triple `head` can be written.
fn estimate(data: &str, head: &str) -> usize {
    let rules = format!("RULE {{ {head} }} WHERE {{ ?s :value ?v }}");
    let fits = |max_construct_bytes| match limited(
        data,
        &rules,
        Limits {
            max_construct_bytes,
            ..Limits::default()
        },
    ) {
        Ok(added) => {
            assert_eq!(added, 1, "{head}");
            true
        }
        Err(message) => {
            assert_eq!(message, "Template expansion byte budget exceeded");
            false
        }
    };
    let (mut low, mut high) = (0, 1 << 16);
    while low < high {
        let middle = (low + high) / 2;
        if fits(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

#[test]
fn the_byte_estimate_of_a_head_counts_every_part_at_full_length() {
    let long = "x".repeat(100);
    let value = |v: &str| format!(":s :value {v} .");
    for (short, longer) in [
        (":a :b :c", ":aL :b :c"),
        (":a :b :c", ":a :bL :c"),
        (":a :b :c", ":a :b :cL"),
        (":a :b \"c\"", ":a :b \"cL\""),
        (":a :b \"c\"@en", ":a :b \"c\"@en-aaaaaaaa-aaaaaaaa-aaaaaaaa-aaaaaaaa-aaaaaaaa-aaaaaaaa-aaaaaaaa-aaaaaaaa-aaaaaaaa-aaaaaaaa-aaaaaaaa"),
        (":a :b \"c\"^^:t", ":a :b \"c\"^^:tL"),
        ("_:b :b :c", "_:bL :b :c"),
        (":a :b <<(:a :b :c)>>", ":a :b <<(:aL :b :c)>>"),
        (":a :b <<(:a :b :c)>>", ":a :b <<(:a :bL :c)>>"),
        (":a :b <<(:a :b :c)>>", ":a :b <<(:a :b :cL)>>"),
    ] {
        let longer = longer.replace('L', &long);
        let (a, b) = (estimate(&value("1"), short), estimate(&value("1"), &longer));
        assert!(b >= a + 90, "{short}: {a}, {longer}: {b}");
    }
    // The same for a value that the body binds.
    for (short, longer) in [
        (":c", ":cL"),
        ("\"c\"", "\"cL\""),
        ("_:b", "_:bL"),
        ("<<(:a :b :c)>>", "<<(:aL :b :c)>>"),
        ("<<(:a :b :c)>>", "<<(:a :bL :c)>>"),
        ("<<(:a :b :c)>>", "<<(:a :b :cL)>>"),
        ("<<(:a :b \"c\")>>", "<<(:a :b \"cL\")>>"),
    ] {
        let longer = longer.replace('L', &long);
        let (a, b) = (
            estimate(&value(short), ":a :b ?v"),
            estimate(&value(&longer), ":a :b ?v"),
        );
        if short == "_:b" {
            // A graph renames its blank nodes when it is loaded.
            assert!(b >= a, "{short}: {a}, {longer}: {b}");
            continue;
        }
        assert!(b >= a + 90, "{short}: {a}, {longer}: {b}");
    }
    // Two triples cost twice as much as one.
    let one = estimate(&value("1"), ":a :b :c");
    let two = |max_construct_bytes| {
        let limits = Limits {
            max_construct_bytes,
            ..Limits::default()
        };
        limited("", "RULE { :a :b :c . :a :b :d } WHERE {}", limits)
    };
    assert_eq!(two(2 * one), Ok(2));
    assert!(two(2 * one - 1).is_err());
    // A variable predicate counts too.
    let predicate = |v: &str| estimate(&value(v), ":a ?v 1");
    assert!(predicate(&format!(":{long}")) >= predicate(":c") + 90);
}
