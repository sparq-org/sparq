//! Session reads must preserve algebra that has no equivalent SPARQL spelling.
use crate::{AclBuilder, Mode, PodStore, Session, UNION_DEFAULT_GRAPH_IRI};
use oxrdf::{Literal, NamedNode, Term};
use serde_json::json;
use sparq_core::Graph;
use sparq_engine::{QueryBudget, QueryResult};

const A: &str = "https://pod.ex/a";
const B: &str = "https://pod.ex/b";
const PRIVATE: &str = "https://pod.ex/private";
const GROUND: &str = "<urn:s> <urn:t> 9";
const PATH: &str = "?s <urn:p>/!(<urn:q>) ?o";

fn iri(s: &str) -> Term {
    NamedNode::new(s).unwrap().into()
}

fn store_with(a: &str, b: &str, private: &str) -> PodStore {
    let mut acl = AclBuilder::new();
    for g in [A, B] {
        acl.access_to(g, |a| a.public().mode(Mode::Read));
    }
    let mut data = Graph::load_dataset(&acl.into_nquads(), "nquads").unwrap();
    for (g, triples) in [(A, a), (B, b), (PRIVATE, private)] {
        data.add_named(iri(g), Graph::load_str(triples, "turtle").unwrap())
            .unwrap();
    }
    let mut store = PodStore::new(data);
    store.materialize_wac().unwrap();
    store
}

fn pod() -> PodStore {
    store_with(
        "<urn:s> <urn:t> 9 ; <urn:p> <urn:m> ; <urn:mask> <urn:hidden> .",
        "<urn:s> <urn:t> 9 . <urn:m> <urn:t> 2 ; <urn:q> 3 . <urn:other> <urn:t> 4 .",
        "<urn:m> <urn:t> <urn:secret> . <urn:secret> <urn:p> <urn:m> .",
    )
}

// The legacy and FROM NAMED injection paths already wrap bare patterns.
fn union(head: &str, body: &str) -> String {
    if cfg!(feature = "legacy-union-default-graph") {
        format!("{head} WHERE {{ {body} }}")
    } else {
        format!("{head} FROM <{UNION_DEFAULT_GRAPH_IRI}> WHERE {{ {body} }}")
    }
}

fn unit(result: QueryResult) {
    assert!(result.vars.is_empty(), "{result:?}");
    assert_eq!(result.rows, [Vec::<Option<Term>>::new()]);
}

#[test]
fn distinct_ground_projection_is_one_empty_mapping() {
    let store = pod();
    let q = union("SELECT DISTINCT *", GROUND);
    unit(store.query_as(&Session::default(), Mode::Read, &q).unwrap());
}

#[test]
fn json_distinct_ground_projection_is_one_empty_mapping() {
    let store = pod();
    let q = union("SELECT DISTINCT *", GROUND);
    let json = store
        .query_json_as(&Session::default(), Mode::Read, &q)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).unwrap(),
        json!({"head":{"vars":[]},"results":{"bindings":[{}]}})
    );
}

#[test]
fn dataset_injection_preserves_zero_columns() {
    unit(
        pod()
            .query_as_rewrite(
                &Session::default(),
                Mode::Read,
                &format!("SELECT DISTINCT * {{ {GROUND} }}"),
            )
            .unwrap(),
    );
}

#[test]
fn count_observes_the_subquery_projection() {
    let q = union(
        "SELECT (COUNT(*) AS ?n)",
        &format!("{{ SELECT DISTINCT * {{ {GROUND} }} }}"),
    );
    let store = pod();
    let who = Session::default();
    let result = store.query_as(&who, Mode::Read, &q).unwrap();
    assert_eq!(result.rows, [vec![Some(Literal::from(1).into())]]);
    let json = store.query_json_as(&who, Mode::Read, &q).unwrap();
    let result: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(result["results"]["bindings"][0]["n"]["value"], "1");
    let ask = union("ASK", &format!("{{ SELECT DISTINCT * {{ {GROUND} }} }}")) + " OFFSET 1";
    assert!(!store.ask_as(&who, Mode::Read, &ask).unwrap());
}

#[test]
fn nested_slices_stay_inside_their_own_projection() {
    let store = pod();
    for (inner, outer) in [("LIMIT 1", "OFFSET 1"), ("OFFSET 1", "LIMIT 0")] {
        let q = union(
            "SELECT *",
            &format!("{{ SELECT * {{ ?s <urn:t> ?o }} {inner} }}"),
        );
        let q = format!("{q} {outer}");
        let result = store.query_as(&Session::default(), Mode::Read, &q).unwrap();
        assert!(result.rows.is_empty(), "{q}: {result:?}");
    }
}

#[test]
fn path_midpoint_joins_across_documents() {
    let store = pod();
    let who = Session::default();
    let q = union("SELECT ?s ?o", PATH);
    let r = store.query_as(&who, Mode::Read, &q).unwrap();
    assert_eq!(
        r.rows,
        [vec![Some(iri("urn:s")), Some(Literal::from(2).into())]]
    );
    let ask = union("ASK", PATH);
    assert!(store.ask_as(&who, Mode::Read, &ask).unwrap());
    assert!(!store
        .ask_as(
            &who,
            Mode::Read,
            &union("ASK", "<urn:s> <urn:p>/!(<urn:q>) 4")
        )
        .unwrap());
}

#[cfg(feature = "pattern-scope")]
#[test]
fn masked_replica_preserves_empty_projection_and_path_midpoint() {
    use crate::{GraphScope, ScopePattern};
    let store = pod();
    let mut scopes = rustc_hash::FxHashMap::default();
    scopes.insert(
        iri(A),
        GraphScope::deny_within(vec![ScopePattern::new(None, Some(iri("urn:mask")), None)]),
    );
    let seen = store.scoped_dataset(&Session::default(), Mode::Read, &scopes);
    let q = union("SELECT DISTINCT *", GROUND);
    unit(seen.query(&q).unwrap());
    let json = seen.query_json(&q).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).unwrap(),
        json!({"head":{"vars":[]},"results":{"bindings":[{}]}})
    );
    assert!(seen.ask(&union("ASK", PATH)).unwrap());
    assert!(!seen.ask(&union("ASK", "?s <urn:mask> ?o")).unwrap());
}

#[test]
fn count_distinct_star_uses_only_user_variables() {
    let store = pod();
    for (body, distinct, all) in [(GROUND, 1, 2), ("?s <urn:t> ?o", 3, 4)] {
        let q = union("SELECT (COUNT(DISTINCT *) AS ?n) (COUNT(*) AS ?all)", body);
        let result = store.query_as(&Session::default(), Mode::Read, &q).unwrap();
        assert_eq!(
            result.rows,
            [vec![
                Some(Literal::from(distinct).into()),
                Some(Literal::from(all).into())
            ]]
        );
    }
}

#[test]
fn a_connected_bgp_is_joined_in_the_order_it_was_written() {
    let n = 400;
    let (mut a, mut b) = (String::new(), String::new());
    for i in 0..n {
        a.push_str(&format!("<urn:x{i}> <urn:p1> <urn:a{i}> ; <urn:p2> <urn:b{i}> .\n"));
        b.push_str(&format!("<urn:a{i}> <urn:q> {i} . <urn:b{i}> <urn:r> {i} .\n"));
    }
    let store = store_with(&a, &b, "");
    // The last two patterns share no variable, so joining them first makes n * n rows.
    let q = union(
        "SELECT ?x ?c ?d",
        "?x <urn:p1> ?a . ?x <urn:p2> ?b . ?a <urn:q> ?c . ?b <urn:r> ?d",
    );
    let budget = QueryBudget { max_rows: Some(20 * n), ..QueryBudget::unlimited() };
    let json = store
        .query_json_as_with_budget(&Session::default(), Mode::Read, &q, &budget)
        .unwrap();
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["results"]["bindings"].as_array().unwrap().len(), n);
}

#[test]
fn describe_star_does_not_describe_the_wrapper_graph() {
    let store = pod();
    let q = union("DESCRIBE *", GROUND);
    let result = store
        .read_as(&Session::default(), Mode::Read, &q, |graph, prepared| {
            let spargebra::Query::Describe { pattern, .. } = prepared.query() else {
                panic!("{q}")
            };
            pattern.on_in_scope_variable(|v| panic!("unexpected DESCRIBE variable {v}"));
            sparq_engine::describe_prepared(graph, prepared)
        })
        .unwrap();
    assert!(result.is_empty());
}

#[test]
fn session_preparation_matches_engine_optimization_and_capacity_checks() {
    let store = store_with(
        "<urn:s> <urn:p> 9223372036854775808 .",
        "<urn:s> <urn:p> 1 .",
        "<urn:s> <urn:p> 2 .",
    );
    let q = format!(
        "VERSION '1.2' SELECT ?s {{ GRAPH <{A}> {{ ?s <urn:p> ?v FILTER(?v = <urn:absent>) }} }}"
    );
    let expected = sparq_engine::PreparedQuery::parse(&q).unwrap();
    let prepared = crate::wrap_read(&q).unwrap();
    assert_eq!(prepared.versions(), ["1.2"]);
    assert_eq!(prepared.query(), expected.query());
    let strict = QueryBudget {
        strict_numeric_capacity: true,
        ..Default::default()
    };
    let err = store
        .query_json_as_with_budget(&Session::default(), Mode::Read, &q, &strict)
        .unwrap_err();
    assert!(err.contains("numeric-representation"), "{err}");
}

#[test]
fn versions_budgets_and_errors_reach_the_caller() {
    use sparq_engine::EbvSemantics;
    let store = pod();
    let s = Session::default();
    let ask = r#"ASK { FILTER(!"z"^^<http://www.w3.org/2001/XMLSchema#boolean>) }"#;
    assert!(store.ask_as(&s, Mode::Read, ask).unwrap());
    let draft = format!("VERSION '1.2' VERSION '1.2-basic' {ask}");
    assert!(!store.ask_as(&s, Mode::Read, &draft).unwrap());
    assert!(store
        .query_as_rewrite(&s, Mode::Read, &draft)
        .unwrap()
        .rows
        .is_empty());
    let rec = QueryBudget {
        ebv_semantics: Some(EbvSemantics::Rec2013),
        ..Default::default()
    };
    assert_eq!(
        store
            .query_json_as_with_budget(&s, Mode::Read, &draft, &rec)
            .unwrap_err(),
        "SPARQL VERSION contradicts explicit EBV semantics"
    );
    let capped = QueryBudget {
        max_rows: Some(1),
        ..Default::default()
    };
    let q = union("SELECT *", "?s <urn:t> ?o");
    assert_eq!(
        store
            .query_json_as_with_budget(&s, Mode::Read, &q, &capped)
            .unwrap_err(),
        "query budget exceeded (max-rows)"
    );
    for q in [
        "VERSION 'unknown' ASK {}",
        "VERSION '1.1' VERSION '1.2' ASK {}",
        "ASK { SERVICE ?endpoint { ?s ?p ?o } }",
        "ASK nonsense",
    ] {
        let error = sparq_engine::ask(&Graph::new(), q).unwrap_err();
        assert_eq!(store.ask_as(&s, Mode::Read, q).unwrap_err(), error);
        assert_eq!(store.query_json_as(&s, Mode::Read, q).unwrap_err(), error);
    }
    assert_eq!(
        store.ask_as(&s, Mode::Read, &q).unwrap_err(),
        "ask() requires an ASK query"
    );
    assert_eq!(
        store
            .query_as(&s, Mode::Read, "DESCRIBE * { ?s ?p ?o }")
            .unwrap_err(),
        "only SELECT and ASK queries are supported"
    );
}

#[test]
fn source_expansion_limit_applies_before_wrapping() {
    let q = format!(
        "PREFIX x: <urn:{}> ASK {{ VALUES ?v {{ {} }} }}",
        "a".repeat(65536),
        "x:v ".repeat(400)
    );
    assert_eq!(
        pod()
            .ask_as(&Session::default(), Mode::Read, &q)
            .unwrap_err(),
        "The SPARQL request takes too much text or work for its size"
    );
}

#[cfg(all(feature = "pattern-scope", feature = "odrl-bridge"))]
#[test]
fn attached_mask_uses_prepared_reads_on_the_partly_visible_graph() {
    let mut store = pod();
    let policy = Graph::load_str(
        &format!("@prefix odrl: <http://www.w3.org/ns/odrl/2/> .
         @prefix sparq: <https://sparq.dev/ns/odrl-pattern-profile#> .
         <urn:part> a sparq:PatternAsset ; sparq:sourceGraph <{A}> ;
           sparq:pattern [ sparq:predicate <urn:mask> ] .
         <urn:rule> a odrl:Set ; odrl:prohibition [ odrl:action odrl:read ; odrl:target <urn:part> ] ."),
        "turtle",
    ).unwrap();
    let s = Session::default();
    let hidden = union("ASK", "?s <urn:mask> ?o");
    assert!(store.ask_as(&s, Mode::Read, &hidden).unwrap());
    store.attach_odrl_policy_graph(&policy).unwrap();
    assert!(!store.ask_as(&s, Mode::Read, &hidden).unwrap());
    assert!(store.ask_as(&s, Mode::Read, &union("ASK", PATH)).unwrap());
    let q = union("SELECT DISTINCT *", GROUND);
    unit(store.query_as(&s, Mode::Read, &q).unwrap());
    unit(
        store
            .query_as_rewrite(&s, Mode::Read, &format!("SELECT DISTINCT * {{ {GROUND} }}"))
            .unwrap(),
    );
    let json = store
        .query_json_as_with_budget(&s, Mode::Read, &q, &QueryBudget::unlimited())
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).unwrap(),
        json!({"head":{"vars":[]},"results":{"bindings":[{}]}})
    );
}

// Compare full RDF terms, unbound cells and multiplicities independent of graph traversal order.
fn bag(result: QueryResult) -> std::collections::HashMap<Vec<Option<Term>>, usize> {
    let mut rows = std::collections::HashMap::new();
    for row in result.rows {
        *rows.entry(row).or_default() += 1;
    }
    rows
}

#[test]
fn generated_queries_match_a_physically_readable_graph() {
    use std::collections::HashSet;

    // The documents have disjoint triples, with joins across them. The reference
    // has only the two readable sets of triples in its real default graph.
    let a = "<urn:s0> <urn:p0> <urn:m0> ; <urn:p1> <urn:m1> .
             <urn:s1> <urn:p0> <urn:m1> . <urn:s2> <urn:p1> <urn:m2> .";
    let b = "<urn:m0> <urn:q0> 0 ; <urn:q1> 1 . <urn:m1> <urn:q0> 2 .
             <urn:m2> <urn:q1> 3 . <urn:s2> <urn:p0> <urn:m2> .";
    let private = "<urn:secret> <urn:p0> <urn:m0> ; <urn:p1> <urn:m1> .
                   <urn:m0> <urn:q0> <urn:secret> . <urn:m1> <urn:q1> <urn:secret> .";
    let store = store_with(a, b, private);
    let oracle = Graph::load_str(&format!("{a}\n{b}"), "turtle").unwrap();
    let who = Session::default();
    let secret = iri("urn:secret");
    let mut seed = 0x51e9_a12b_u64;
    let mut draw = |n| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) % n
    };
    for _ in 0..24 {
        let p = format!("<urn:p{}>", draw(2));
        let q = format!("<urn:q{}>", draw(2));
        let left = format!("?s {p} ?m");
        let right = format!("?m {q} ?o");
        let path = format!("?s {p}/!({q}) ?o");
        let limit = draw(2) + 1;
        let offset = draw(2);
        let value = format!("<urn:s{}>", draw(3));
        for (head, body) in [
            ("SELECT *", format!("{left} OPTIONAL {{ {right} }}")),
            ("SELECT *", format!("{left} MINUS {{ {right} }}")),
            ("SELECT *", format!("{left} FILTER EXISTS {{ {right} }}")),
            ("SELECT ?s (COUNT(*) AS ?n)", format!("{left} . {right}")),
            ("SELECT *", format!("{{ SELECT ?s ?m {{ {left} }} ORDER BY ?s LIMIT {limit} OFFSET {offset} }} . {right}")),
            ("SELECT *", format!("VALUES ?s {{ {value} {value} }} {left}")),
            ("SELECT *", format!("?s {p} _:mid . _:mid {q} ?o")),
            ("SELECT *", path.clone()),
            ("SELECT DISTINCT *", format!("{value} {p} <urn:m{}>", draw(3))),
        ] {
            let suffix = if head.contains("COUNT") { " GROUP BY ?s" } else { "" };
            let plain = format!("{head} {{ {body} }}{suffix}");
            let query = union(head, &body) + suffix;
            let expected = sparq_engine::query(&oracle, &plain).unwrap();
            let got = store.query_as(&who, Mode::Read, &query).unwrap();
            let injected = store.query_as_rewrite(&who, Mode::Read, &plain).unwrap();
            for result in [&got, &injected] {
                assert_eq!(result.vars, expected.vars, "{query}");
                assert!(!result.rows.iter().flatten().flatten().any(|v| v == &secret), "{query}");
            }
            let expected = bag(expected);
            assert_eq!(bag(got), expected, "{query}");
            assert_eq!(bag(injected), expected, "{plain}");
        }
        // The public SELECT/ASK methods reject graph forms. Exercise the same
        // session preparation and view with the engine's graph executor.
        let head = "CONSTRUCT { ?s <urn:result> ?o . ?__sg0 <urn:unexpected> ?o }";
        let expected =
            sparq_engine::construct(&oracle, &format!("{head} WHERE {{ {path} }}")).unwrap();
        let query = union(head, &path);
        let got = store
            .read_as(&who, Mode::Read, &query, sparq_engine::construct_prepared)
            .unwrap();
        assert_eq!(
            got.into_iter().collect::<HashSet<_>>(),
            expected.into_iter().collect::<HashSet<_>>(),
            "{query}"
        );
    }
}

/// One `GRAPH` pattern is joined per triple pattern, so the joins must not nest as deep as the
/// query is long.
#[test]
fn a_very_long_pattern_list_is_answered() {
    // Debug builds need more than the stack of a test thread for one chain of joins, and
    // several times this one for 8,000 nested joins.
    let run = std::thread::Builder::new().stack_size(16 << 20);
    let answers = || {
        let body = "<urn:s> <urn:p> <urn:m> . ".repeat(8_000);
        let store = pod();
        let session = Session::default();
        let q = union("SELECT *", &body);
        unit(store.query_as(&session, Mode::Read, &q).unwrap());
        let ask = union("ASK", &body);
        let json = store.query_json_as(&session, Mode::Read, &ask).unwrap();
        assert!(json.contains("true"), "{json}");
    };
    run.spawn(answers).unwrap().join().unwrap();
}
