//! sq-gq28y (issue #1546): end-to-end enforcement of the **spec-conformant
//! empty-default + union-default-graph opt-in** through the REAL `PodStore` read path, per
//! the *Access-Controlled SPARQL Query over a Solid Pod* Editor's Draft (`jeswr/solid-sparql-query`).
//!
//! This is the DEFAULT behaviour (issue #1546: "spec compliant - empty by default"). A query
//! that asks for the union gets the same answer under the `legacy-union-default-graph` escape
//! hatch, so only the tests of a query that does not ask are gated off there. Their union-always
//! mirror image is in the legacy-gated tests of `tests/e2e.rs` and `tests/hardening.rs`.

use sparq_core::Graph;
use sparq_solid::fixture::{wac_fixture, ALICE, CAROL};
use sparq_solid::{Mode, PodStore, Session, UNION_DEFAULT_GRAPH_IRI};

fn store() -> PodStore {
    let g = Graph::load_dataset(&wac_fixture(), "nquads").expect("fixture loads");
    let mut s = PodStore::new(g);
    s.materialize_wac().expect("materialize");
    s
}

fn alice() -> Session<'static> {
    Session { agent: Some(ALICE), client: None, issuer: None, now: None }
}
fn carol() -> Session<'static> {
    Session { agent: Some(CAROL), client: None, issuer: None, now: None }
}

// The bare default-graph title probe; the hand-computed union counts (matching tests/e2e.rs)
// are alice=599, carol=407, anon=144.
#[cfg(not(feature = "legacy-union-default-graph"))]
const BARE: &str = "SELECT ?title WHERE { ?s <https://ex.dev/ns#title> ?title }";

/// Opt into the union default graph: `FROM <reserved>` on an otherwise-bare query.
fn opt_in(body: &str) -> String {
    format!("SELECT ?title FROM <{}> WHERE {{ {} }}", UNION_DEFAULT_GRAPH_IRI, body)
}

/// Draft §4: "default graph: empty, always, unless the query explicitly requests otherwise".
/// A bare default-graph pattern with NO opt-in matches nothing — for every session.
#[cfg(not(feature = "legacy-union-default-graph"))]
#[test]
fn bare_default_graph_pattern_is_empty_without_opt_in() {
    let s = store();
    assert_eq!(s.query_as(&alice(), Mode::Read, BARE).unwrap().rows.len(), 0, "alice");
    assert_eq!(s.query_as(&carol(), Mode::Read, BARE).unwrap().rows.len(), 0, "carol");
    assert_eq!(s.query_as(&Session::default(), Mode::Read, BARE).unwrap().rows.len(), 0, "anon");
}

/// Draft §4: with the reserved IRI in a `FROM` clause, the default graph FOR THAT QUERY is
/// the union of the session's authorized named graphs — reproducing today's union counts.
#[test]
fn union_default_opt_in_reproduces_authorized_union() {
    let s = store();
    let q = opt_in("?s <https://ex.dev/ns#title> ?title");
    assert_eq!(s.query_as(&alice(), Mode::Read, &q).unwrap().rows.len(), 599, "alice union");
    assert_eq!(s.query_as(&carol(), Mode::Read, &q).unwrap().rows.len(), 407, "carol union");
    assert_eq!(
        s.query_as(&Session::default(), Mode::Read, &q).unwrap().rows.len(),
        144,
        "anon union"
    );
}

/// The opt-in is PER-REQUEST: it is a pure function of the query's dataset clause and leaves
/// no state on the store/session. Interleaving opt-in and bare queries on the SAME store and
/// session never leaks the union view into a subsequent bare request.
#[cfg(not(feature = "legacy-union-default-graph"))]
#[test]
fn opt_in_is_per_request_with_no_state_leak() {
    let s = store();
    let q = opt_in("?s <https://ex.dev/ns#title> ?title");
    assert_eq!(s.query_as(&alice(), Mode::Read, &q).unwrap().rows.len(), 599, "opt-in 1");
    // A following BARE request must be empty — the previous opt-in did not stick.
    assert_eq!(s.query_as(&alice(), Mode::Read, BARE).unwrap().rows.len(), 0, "bare after opt-in");
    // And opting back in still works (no state was consumed/poisoned either).
    assert_eq!(s.query_as(&alice(), Mode::Read, &q).unwrap().rows.len(), 599, "opt-in 2");
}

/// Explicit `GRAPH` patterns are UNAFFECTED by the feature: they range over the authorized
/// named graphs with or without the opt-in (only the empty/union DEFAULT graph is gated).
#[test]
fn explicit_graph_pattern_unaffected_by_feature() {
    let s = store();
    let q = "SELECT ?title WHERE { GRAPH ?g { ?s <https://ex.dev/ns#title> ?title } }";
    assert_eq!(s.query_as(&alice(), Mode::Read, q).unwrap().rows.len(), 599, "alice GRAPH");
    assert_eq!(s.query_as(&Session::default(), Mode::Read, q).unwrap().rows.len(), 144, "anon GRAPH");
}

/// Draft §4: the reserved IRI in `FROM NAMED` position "names nothing (treated as absent)".
/// It must be STRIPPED — NOT intersected — so `GRAPH ?g` still ranges over the full
/// authorized set (leaving it would wrongly collapse the named-graph set to empty).
#[test]
fn reserved_iri_in_from_named_is_absent_graph_stays_usable() {
    let s = store();
    let with_reserved = format!(
        "SELECT ?title FROM NAMED <{}> WHERE {{ GRAPH ?g {{ ?s <https://ex.dev/ns#title> ?title }} }}",
        UNION_DEFAULT_GRAPH_IRI
    );
    let plain = "SELECT ?title WHERE { GRAPH ?g { ?s <https://ex.dev/ns#title> ?title } }";
    // identical to the query WITHOUT the reserved IRI: it contributed nothing and did not
    // restrict the authorized named-graph set.
    assert_eq!(
        s.query_as(&alice(), Mode::Read, &with_reserved).unwrap().rows.len(),
        s.query_as(&alice(), Mode::Read, plain).unwrap().rows.len(),
        "reserved FROM NAMED must be a no-op, not a restriction",
    );
    assert_eq!(s.query_as(&alice(), Mode::Read, &with_reserved).unwrap().rows.len(), 599);
}

#[test]
fn union_with_empty_graph_pattern_requires_a_readable_named_graph() {
    let s = small_store();
    for (name, readable) in [
        (N1, true),
        (SECRET, false),
        ("https://pod.ex/absent", false),
    ] {
        let q = format!(
            "ASK FROM <{UNION_DEFAULT_GRAPH_IRI}> FROM NAMED <{name}> {{ GRAPH <{name}> {{ }} }}"
        );
        assert_eq!(s.ask_as(&alice(), Mode::Read, &q).unwrap(), readable, "{q}");
    }
}

/// The reserved IRI is a signal, never a graph name: even under the opt-in, `GRAPH ?g` never
/// binds it, and it never appears in results.
#[test]
fn reserved_iri_never_binds_graph_variable() {
    let s = store();
    // Opt into the union default graph AND enumerate graph names with `GRAPH ?g`.
    let q = format!(
        "SELECT ?g FROM <{}> WHERE {{ GRAPH ?g {{ ?s <https://ex.dev/ns#title> ?o }} }}",
        UNION_DEFAULT_GRAPH_IRI
    );
    let res = s.query_as(&alice(), Mode::Read, &q).unwrap();
    let bound_reserved = res
        .rows
        .iter()
        .flatten()
        .filter_map(|t| t.as_ref())
        .any(|t| t.to_string().contains(UNION_DEFAULT_GRAPH_IRI));
    assert!(!bound_reserved, "reserved IRI must never bind ?g or surface in results");
    assert!(!res.rows.is_empty(), "alice still sees her authorized graphs");
}

/// Fail-closed exact-match: a near-miss IRI is a normal (absent) dataset reference, NOT the
/// opt-in — it must NOT silently enable the union default graph.
#[test]
fn near_miss_iri_does_not_enable_union_fail_closed() {
    let s = store();
    let q = "SELECT ?title FROM <http://www.w3.org/ns/solid/sparql#union-default-graphX> \
             WHERE { ?s <https://ex.dev/ns#title> ?title }";
    assert_eq!(
        s.query_as(&alice(), Mode::Read, q).unwrap().rows.len(),
        0,
        "a near-miss IRI must not opt into the union default graph",
    );
}

/// The opt-in is honoured on ALL read entry points, and the empty-default is a genuine
/// non-disclosure property at the aggregate level too (draft §5): a COUNT over a bare
/// pattern is 0 without the opt-in.
#[cfg(not(feature = "legacy-union-default-graph"))]
#[test]
fn ask_json_and_aggregate_honour_opt_in() {
    let s = store();
    // ASK: false on the bare pattern (empty default), true on the opt-in.
    assert!(!s.ask_as(&alice(), Mode::Read, "ASK { ?s <https://ex.dev/ns#title> ?t }").unwrap());
    let ask_opt = format!("ASK FROM <{}> {{ ?s <https://ex.dev/ns#title> ?t }}", UNION_DEFAULT_GRAPH_IRI);
    assert!(s.ask_as(&alice(), Mode::Read, &ask_opt).unwrap());
    // Aggregate: COUNT over the bare pattern discloses nothing without the opt-in.
    let json_bare = s
        .query_json_as(&alice(), Mode::Read, "SELECT (COUNT(?s) AS ?n) WHERE { ?s <https://ex.dev/ns#title> ?t }")
        .unwrap();
    assert!(json_bare.contains("\"value\":\"0\""), "COUNT must be 0 without opt-in: {json_bare}");
}

// ── the reserved IRI combined with other dataset clauses ──

const N1: &str = "https://pod.ex/n1";
const N2: &str = "https://pod.ex/n2";
const SECRET: &str = "https://pod.ex/secret";

/// Three documents, each with one title equal to its own IRI. Alice may read `N1` and `N2`;
/// `SECRET` exists and is not readable by her.
fn small_store() -> PodStore {
    let mut nq = String::new();
    for doc in [N1, N2, SECRET] {
        nq.push_str(&format!(
            "<{doc}#it> <https://ex.dev/ns#title> \"{doc}\" <{doc}> .\n"
        ));
        let agent = if doc == SECRET { CAROL } else { ALICE };
        for (p, o) in [
            (
                "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
                "http://www.w3.org/ns/auth/acl#Authorization",
            ),
            ("http://www.w3.org/ns/auth/acl#accessTo", doc),
            ("http://www.w3.org/ns/auth/acl#agent", agent),
            (
                "http://www.w3.org/ns/auth/acl#mode",
                "http://www.w3.org/ns/auth/acl#Read",
            ),
        ] {
            nq.push_str(&format!("<{doc}.acl#a> <{p}> <{o}> <{doc}.acl> .\n"));
        }
    }
    let mut s = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("loads"));
    s.materialize_wac().expect("materialize");
    s
}

/// The documents whose titles Alice's query returns, sorted.
fn docs(s: &PodStore, from: &[String], body: &str) -> Vec<String> {
    let q = format!(
        "PREFIX ex: <https://ex.dev/ns#> SELECT ?t {} WHERE {{ {body} }}",
        from.join(" ")
    );
    let res = s
        .query_as(&alice(), Mode::Read, &q)
        .unwrap_or_else(|e| panic!("{q}: {e}"));
    let mut out: Vec<String> = res
        .rows
        .iter()
        .map(|r| match r[0].as_ref() {
            Some(oxrdf::Term::Literal(l)) => l.value().to_owned(),
            other => format!("{other:?}"),
        })
        .collect();
    out.sort();
    out
}

fn from(iri: &str) -> String {
    format!("FROM <{iri}>")
}
fn named(iri: &str) -> String {
    format!("FROM NAMED <{iri}>")
}

const IN_DEFAULT: &str = "?s ex:title ?t";
const IN_GRAPH: &str = "GRAPH ?g { ?s ex:title ?t }";

/// The union already contains every readable graph, so another `FROM` adds nothing, readable
/// or not, in either order. Without `FROM NAMED` the named graphs stay the readable ones.
#[test]
fn union_with_another_from_is_still_the_readable_union() {
    let s = small_store();
    for other in [N1, SECRET, "https://pod.ex/absent"] {
        let mut clauses = vec![from(UNION_DEFAULT_GRAPH_IRI), from(other)];
        for _ in 0..2 {
            assert_eq!(docs(&s, &clauses, IN_DEFAULT), [N1, N2], "{clauses:?}");
            assert_eq!(docs(&s, &clauses, IN_GRAPH), [N1, N2], "{clauses:?}");
            clauses.reverse();
        }
    }
}

/// `FROM NAMED` limits `GRAPH` and leaves the union default graph whole; naming an unreadable
/// graph gives `GRAPH` nothing. Every order of two and of three clauses gives the same answer.
#[test]
fn union_with_from_named_limits_only_graph_patterns() {
    let s = small_store();
    for (name, visible) in [(N1, vec![N1]), (SECRET, vec![])] {
        for other in [None, Some(N1), Some(N2), Some(SECRET)] {
            let mut clauses = vec![from(UNION_DEFAULT_GRAPH_IRI), named(name)];
            clauses.extend(other.map(from));
            for i in 0..clauses.len() * 2 {
                if i == clauses.len() {
                    clauses.reverse();
                }
                clauses.rotate_left(1);
                assert_eq!(docs(&s, &clauses, IN_DEFAULT), [N1, N2], "{clauses:?}");
                assert_eq!(docs(&s, &clauses, IN_GRAPH), visible, "{clauses:?}");
            }
        }
    }
}

/// The `FROM NAMED` limit reaches `GRAPH` patterns wherever they stand in the query, and both
/// kinds of pattern can be used in one query.
#[test]
fn union_with_from_named_limits_nested_graph_patterns() {
    let s = small_store();
    let clauses = [from(UNION_DEFAULT_GRAPH_IRI), named(N1)];
    let fixed = |doc: &str| format!("GRAPH <{doc}> {{ ?s ex:title ?t }}");
    let cases: Vec<(String, Vec<&str>)> = vec![
        (fixed(N1), vec![N1]),
        (fixed(N2), vec![]),
        (fixed(SECRET), vec![]),
        (format!("?s ex:title ?t . {IN_GRAPH}"), vec![N1]),
        (format!("{{ {IN_GRAPH} }} UNION {{ {} }}", fixed(N2)), vec![N1]),
        (format!("{{ SELECT ?t WHERE {{ {IN_GRAPH} }} }}"), vec![N1]),
        ("?s ex:title ?t FILTER EXISTS { GRAPH ?g { ?s ex:title ?t } }".into(), vec![N1]),
        ("?s ex:title ?t FILTER NOT EXISTS { GRAPH ?g { ?s ex:title ?t } }".into(), vec![N2]),
        ("?s ex:title ?t MINUS { GRAPH ?g { ?s ex:title ?t } }".into(), vec![N2]),
        (
            "?s ex:title ?t OPTIONAL { GRAPH ?g { ?s ex:title ?u } } FILTER(!BOUND(?g))".into(),
            vec![N2],
        ),
        (
            "?s ex:title ?t BIND(EXISTS { GRAPH ?g { ?s ex:title ?t } } AS ?in) FILTER(?in)".into(),
            vec![N1],
        ),
        (
            "{ SELECT ?t WHERE { ?s ex:title ?t } ORDER BY EXISTS { GRAPH ?g { ?s ex:title ?t } } LIMIT 1 }"
                .into(),
            vec![N2],
        ),
        (
            "{ SELECT ?t (SUM(IF(EXISTS { GRAPH ?g { ?s ex:title ?t } }, 1, 0)) AS ?n) \
             WHERE { ?s ex:title ?t } GROUP BY ?t } FILTER(?n = 1)"
                .into(),
            vec![N1],
        ),
        ("GRAPH ?g { GRAPH ?h { ?s ex:title ?t } }".into(), vec![N1]),
        ("GRAPH ?g { ?s ex:title|ex:none ?t }".into(), vec![N1]),
        ("?s ex:title|ex:none ?t".into(), vec![N1, N2]),
    ];
    for (body, want) in cases {
        assert_eq!(docs(&s, &clauses, &body), want, "{body}");
    }
}

/// The union default graph is visible to a default-graph pattern inside `EXISTS`, wherever an
/// expression can stand.
#[test]
fn union_reaches_exists_in_every_expression_position() {
    let s = small_store();
    let clauses = [from(UNION_DEFAULT_GRAPH_IRI)];
    let has_n1 = format!("EXISTS {{ ?s ex:title \"{N1}\" }}");
    for (body, want) in [
        (format!("?s ex:title ?t FILTER {has_n1}"), N1),
        (
            format!("?s ex:title ?t BIND({has_n1} AS ?in) FILTER(?in)"),
            N1,
        ),
        (
            format!("{{ SELECT ?t WHERE {{ ?s ex:title ?t }} ORDER BY {has_n1} LIMIT 1 }}"),
            N2,
        ),
        (
            format!(
                "{{ SELECT ?t (SUM(IF({has_n1}, 1, 0)) AS ?n) \
                 WHERE {{ ?s ex:title ?t }} GROUP BY ?t }} FILTER(?n = 1)"
            ),
            N1,
        ),
    ] {
        assert_eq!(docs(&s, &clauses, &body), [want], "{body}");
    }
}

/// Without the reserved IRI, dataset clauses keep their SPARQL 1.1 meaning.
#[cfg(not(feature = "legacy-union-default-graph"))]
#[test]
fn dataset_clauses_without_the_reserved_iri_are_unchanged() {
    let s = small_store();
    assert_eq!(docs(&s, &[from(N1)], IN_DEFAULT), [N1]);
    assert!(docs(&s, &[from(N1)], IN_GRAPH).is_empty());
    assert!(docs(&s, &[named(N1)], IN_DEFAULT).is_empty());
    assert_eq!(docs(&s, &[named(N1)], IN_GRAPH), [N1]);
    assert!(docs(&s, &[from(SECRET), named(SECRET)], IN_DEFAULT).is_empty());
}
