mod bounded;
mod choices;
mod comparisons;
mod conditions;
mod domains;
mod few_rows;
mod inputs;
mod malformed;
mod projections;
mod tail;
mod windows;
use super::*;
use crate::artifacts::local;
use checks::valid;
use oxrdf::Term;

const PREFIX: &str = "PREFIX : <urn:payments:> ";
const B: &str = "ASK { ?s :account ?a . ?s :amount ?v . FILTER NOT EXISTS { ?s :returned true } }";
const C: &str = "SELECT ?v { ?s :amount ?v }";
const D: &str = "SELECT ?g (COUNT(*) AS ?n) { ?s :category ?g } GROUP BY ?g";

pub(crate) fn payments(i: u8, mask: u8) -> Credential {
    let mut doc = licence(i, &[], false).document;
    for (j, v) in ["1250.00", "1250.00", "1310.50"].iter().enumerate() {
        if mask & (1 << j) != 0 {
            doc += &format!(
                r#"<urn:s{j}> <urn:payments:amount> "{v}"^^<http://www.w3.org/2001/XMLSchema#decimal> .
<urn:s{j}> <urn:payments:account> <urn:a{j}> .
<urn:s{j}> <urn:payments:category> <urn:g{}> .
"#,
                j / 2
            );
        }
    }
    doc += r#"<urn:s0> <urn:payments:returned> "true"^^<http://www.w3.org/2001/XMLSchema#boolean> .
<urn:a> <urn:equal> <urn:a> .
_:b <urn:local> "01"^^<http://www.w3.org/2001/XMLSchema#integer> .
"#;
    columns::issue(
        &doc,
        &issuer(i).method,
        &keypair_from_seed(&[i; 32]),
        [i; 32],
    )
    .unwrap()
}
pub(crate) fn req(q: &str, slots: u8) -> Request {
    let mut r = request([1; 32]);
    r.query = format!("{PREFIX}{q}");
    r.max_results = 256;
    r.max_credentials = slots;
    r.max_bytes = 1 << 20;
    r
}
// Several credentials order a subject by its short key.
fn short_iris(mut r: Request) -> Request {
    r.checks.conditions = vec![Condition::ShortIri];
    r
}
fn evaluate(r: &Request, w: &[&Imported]) -> Relation {
    let plan = r
        .admit(r.verification_key)
        .unwrap_or_else(|e| panic!("{e:?} {}", r.query));
    Relation::select(r, &plan, w, &Inputs::default())
        .unwrap_or_else(|e| panic!("{e:?} {}", r.query))
}
// Packing a public answer deliberately initializes fresh witness slots.
// Keep the original assignment so a changed term is the only difference.
fn repack(p: &Relation, select: Select) -> Relation {
    let mut changed = p.clone();
    let program = p.statement.shape.program.as_ref().unwrap();
    let mut release = program.release(Some(select)).unwrap();
    release.labels.clone_from(&p.statement.release.labels);
    changed.statement.release = release;
    changed
}

fn bag(rows: &[Vec<Option<Term>>]) -> Vec<Vec<Option<String>>> {
    let mut result = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|v| v.as_ref().map(ToString::to_string))
                .collect()
        })
        .collect::<Vec<_>>();
    result.sort();
    result
}
// The method applies SPARQL 1.2 whether or not the query says so.
fn labelled(query: &str) -> String {
    format!("VERSION '1.2' {query}")
}
fn compare(r: &Request, graph: &sparq_core::Graph, p: &Relation) {
    compare_using(r, graph, p, &Default::default());
}

// Use only when neither ORDER BY nor the choice between equal extrema
// can affect the answer. The engine has separate canonical tie rules.
fn compare_expressions(r: &Request, graph: &sparq_core::Graph, p: &Relation) {
    compare_using(
        r,
        graph,
        p,
        &sparq_engine::QueryBudget {
            canonical_answers: true,
            ..Default::default()
        },
    );
}

fn check_expressions(r: &Request, doc: &Credential) -> Relation {
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let p = evaluate(r, &[&Imported::import(doc).unwrap()]);
    compare_expressions(r, &graph, &p);
    p
}

fn compare_using(
    r: &Request,
    graph: &sparq_core::Graph,
    p: &Relation,
    budget: &sparq_engine::QueryBudget,
) {
    let query = labelled(&r.query);
    if let Some(g) = &p.statement.release.graph {
        let plain = sparq_engine::construct(graph, &query).unwrap();
        let expected = sparq_canon::canonicalize_nquads(
            &plain.iter().map(|t| format!("{t} .\n")).collect::<String>(),
        )
        .unwrap();
        assert_eq!(g.nquads(), expected, "{}", r.query);
        assert_eq!(Construct::read(&g.json()).unwrap(), *g);
        assert_eq!(Construct::from_nquads(&expected).unwrap(), *g);
    } else if let Some(s) = &p.statement.release.select {
        let plain = sparq_engine::query_with_budget(graph, &query, budget).unwrap();
        assert_eq!(
            s.variables,
            plain.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>()
        );
        // The query decides whether the differential is sequence sensitive.
        // A dropped plan flag must never turn this into a bag comparison.
        use spargebra::{algebra::GraphPattern as G, Query, SparqlParser};
        let Query::Select { pattern, .. } = SparqlParser::new().parse_query(&r.query).unwrap()
        else {
            panic!("expected a SELECT query")
        };
        let mut outer = &pattern;
        while let G::Slice { inner, .. } | G::Distinct { inner } | G::Reduced { inner } = outer {
            outer = inner;
        }
        let ordered =
            matches!(outer, G::Project { inner, .. } if matches!(**inner, G::OrderBy { .. }));
        assert_eq!(
            p.statement.shape.program.as_ref().unwrap().ordered_result(),
            ordered,
            "{}",
            r.query
        );
        if ordered {
            assert_eq!(s.rows, plain.rows, "{}", r.query);
        } else {
            assert_eq!(bag(&s.rows), bag(&plain.rows), "{}", r.query);
        }
        assert_eq!(Select::read(&s.json()).unwrap(), *s);
    } else {
        assert_eq!(
            p.statement.answer,
            sparq_engine::ask_with_budget(graph, &query, budget).unwrap(),
            "{}",
            r.query
        );
    }
}
// Refuse ambiguous extrema even when a filter or aggregation reads data.
// Exercise unambiguous inputs separately across every wallet mask.
#[test]
fn unsupported_constant_queries_refuse_before_setup() {
    for q in [
    "SELECT (COUNT(*) AS ?n) (SUM(?v) AS ?s) (MIN(?v) AS ?lo) (MAX(?v) AS ?hi) { ?s1 :amount ?v }",
    "SELECT (MIN(?n) AS ?s) (MAX(?n) AS ?c) { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?n { 1 1.0 1.00 } }",
    "SELECT (AVG(?n) AS ?c) { VALUES ?n { -0.000000000000000001 0 } }",
    "SELECT (AVG(?n) AS ?c) { VALUES ?n { 0.000000000000000001 0 } }",
    "SELECT (SUM(?n) AS ?c) { VALUES ?n { 1.00 1.00 } }",
    "SELECT (SUM(?n) AS ?c) { VALUES ?n { \"1\"^^<http://www.w3.org/2001/XMLSchema#decimal> } }",
    "SELECT (MIN(?n) AS ?s) (MAX(?n) AS ?c) { VALUES ?n { 1 1.0 1.00 } }",
    "SELECT ?x { VALUES ?x { 1 2 } OPTIONAL { VALUES ?z { 3 } FILTER(?missing) } }",
    "SELECT (SUM(?v) AS ?s) (AVG(?v) AS ?a) { VALUES ?v { 1 \"x\" } }",
    "SELECT (AVG(?n) AS ?avg) (COUNT(?n) AS ?count) { VALUES ?n { 1 2 UNDEF } }",
    "SELECT ?x {{SELECT ?x {VALUES ?x {3 1 2}} ORDER BY ?x}} LIMIT 1",
    r#"SELECT ?x { VALUES ?x { false true "b" "a" } } ORDER BY ?x"#,
    r#"SELECT ?x { VALUES ?x { "a" true "b" false 5 } } ORDER BY ?x LIMIT 3"#,
    r#"SELECT ?x { VALUES ?x { "a"@fr "b" "2024-01-01"^^<http://www.w3.org/2001/XMLSchema#date> "2024-01-01T00:00:00Z"^^<http://www.w3.org/2001/XMLSchema#dateTime> true false 1 } } ORDER BY ?x"#,
    "SELECT REDUCED ?x { VALUES ?x { 3 3 2 2 } } ORDER BY ?x",
    "SELECT ?x { { SELECT ?x { VALUES ?x { 2 3 1 } } ORDER BY ?x LIMIT 2 } }",
    ] {
        let r = req(q, 1);
        assert_eq!(r.admit(r.verification_key).unwrap_err(), Error::UnsupportedQuery, "{q}");
        assert_eq!(r.explain().setup_bytes, 0, "{q}");
    }
}

const CASES: &[&str] = &[
    "SELECT ?v { VALUES ?v { 1 2 } MINUS { VALUES ?x { 3 4 } } }",
    "SELECT ?a ?b { VALUES (?a ?b) { (1 UNDEF) (1 2) (UNDEF 3) } MINUS { VALUES ?b { 2 } } }",
    "SELECT ?a ?b { VALUES (?a ?b) { (1 UNDEF) (1 2) } VALUES ?b { 2 3 } }",
    B,
    C,
    D,
    r#"SELECT ?x { VALUES ?x { "x"@en ""@en "abcdefghijklmnop"@en } FILTER (?x) }"#,
    r#"SELECT ?x { VALUES ?x { "x"@en ""@en "abcdefghijklmnop"@en } FILTER (!?x) }"#,
    "SELECT (AVG(?n) AS ?c) { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?n { -0.000000000000000001 0 } }",
    "SELECT (AVG(?n) AS ?c) { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?n { 0.000000000000000001 0 } }",
    r#"SELECT ?x { VALUES ?x { "2000-02-29"^^<http://www.w3.org/2001/XMLSchema#date> } FILTER (?x < "2001-02-28"^^<http://www.w3.org/2001/XMLSchema#date>) }"#,
    "SELECT ?s { ?s :amount ?v FILTER EXISTS { ?s :account ?a MINUS { ?s :returned ?r } } }",
    "SELECT ?s { ?s :amount ?v FILTER EXISTS { { SELECT ?a WHERE { ?other :account ?a } } } }",
    "SELECT ?n (COUNT(*) AS ?c) { VALUES ?n { 1 1.0 1.00 } } GROUP BY ?n",
    "SELECT (SUM(?n) AS ?c) { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?n { 1.00 1.00 } }",
    "SELECT (SUM(?n) AS ?c) { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?n { \"1\"^^<http://www.w3.org/2001/XMLSchema#decimal> } }",
    "SELECT (SUM(?n) AS ?c) { VALUES ?n { 1 2 } }",
    "SELECT (AVG(?n) AS ?c) { VALUES ?n { 1 2 4 } }",
    "SELECT (MIN(?n) AS ?s) (MAX(?n) AS ?c) { FILTER EXISTS { <urn:s0> :account <urn:a0> } VALUES ?n { 2 1 2 } }",
    "SELECT ?s { ?s :amount ?v FILTER EXISTS { ?x :account ?a FILTER(?x = ?s) } }",
    "SELECT ?s { ?s :amount ?v FILTER NOT EXISTS { ?s :account ?a FILTER NOT EXISTS { ?s :returned true } } }",
    "SELECT (COUNT(*) AS ?c) { ?s :amount ?v } HAVING (COUNT(*) > 0)",
    "SELECT ?v { VALUES ?v { false true 0 1 -2 } FILTER (?v) }",
    "SELECT ?x { VALUES ?x { 1 2 3 4 } FILTER (?x > 2 && ?x < 4) }",
    "SELECT ?x { VALUES ?x { 1 2 } FILTER (! (?x = false)) }",
    "SELECT ?x { VALUES ?x { 1 2 } FILTER (! (?x = <urn:abc>)) }",
    "SELECT ?x { VALUES ?x { 1 2 } FILTER (! (?x = \"a\"@en)) }",
    "SELECT ?x { VALUES ?x { \"a\"@en \"b\"@en } FILTER (?x > \"a\"@en) }",
    "SELECT ?s { ?s :amount ?a FILTER EXISTS { ?s :account ?x FILTER (?a > 1250) } }",
    "SELECT ?v { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?v { 1 2 } MINUS { VALUES ?x { 3 4 } } }",
    "SELECT ?s { ?s :account ?a . ?x :amount ?v FILTER NOT EXISTS { ?x :returned true } }",
    "SELECT ?s { ?s :account ?a . ?x :amount ?v FILTER EXISTS { ?s :returned true } }",
    "SELECT ?x { VALUES ?x { 1 2 3 } FILTER(?x NOT IN (2,3)) }",
    "SELECT ?x { VALUES ?x { 1 2 3 } FILTER(?x IN (1,3)) }",
    "SELECT ?x { VALUES ?x { 1 2 } FILTER(!(?x = \"1\")) }",
    "SELECT ?x { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?x { 1 2 } OPTIONAL { VALUES ?z { 3 } FILTER(?missing) } }",
    "SELECT ?x { VALUES ?x { 1 2 } FILTER (BOUND(?x) || ?missing) }",
    "SELECT (COUNT(DISTINCT *) AS ?n) { VALUES (?x ?y) { (1 2) (1 2) (1 UNDEF) } }",
    "SELECT (SUM(?v) AS ?s) (AVG(?v) AS ?a) { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?v { 1 \"x\" } }",
    "SELECT ?x { VALUES ?x { 1 2 } FILTER (?x = 1 || ?missing < 2) }",
    "SELECT (AVG(?v) AS ?avg) { ?s :amount ?v }",
    "SELECT (AVG(?n) AS ?avg) { VALUES ?n { -1 -2 -2 } }",
    "SELECT (AVG(?n) AS ?avg) { VALUES ?n { 1 3 } }",
    "ASK { ?s :account ?a FILTER EXISTS { ?s :amount ?v FILTER(?v > 1300) } }",
    "ASK { FILTER NOT EXISTS { ?s :amount ?v } }",
    "ASK { ?s :amount ?v FILTER(?v < 1000) }",
    "SELECT ?a ?r { ?s :account ?a OPTIONAL { ?s :returned ?r FILTER(?r = true) } }",
    "SELECT ?a ?r { ?s :account ?a OPTIONAL { ?s :returned ?r FILTER(?r = false) } }",
    "SELECT ?a { ?s :account ?a MINUS { ?s :returned true } }",
    "SELECT ?a { ?s :account ?a MINUS { ?other :returned true } }",
    "SELECT ?a ?b { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES (?a ?b) { (1 UNDEF) (1 2) (UNDEF 3) } MINUS { VALUES ?b { 2 } } }",
    "SELECT ?a ?b { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES (?a ?b) { (1 UNDEF) (1 2) } VALUES ?b { 2 3 } }",
    "SELECT ?v { { SELECT ?v { ?s :amount ?v } } UNION { VALUES ?v { 2 2 } } }",
    "SELECT ?s ?v { ?s :amount ?v } VALUES ?s { <urn:s1> <urn:s1> }",
    "SELECT ?v { ?s :amount ?v FILTER (?v >= 1250 && (?v < 1300 || !BOUND(?u))) }",
    "SELECT ?s { ?s :amount ?v FILTER (?v = 1250 && !sameTerm(?v,1250)) }",
    "SELECT ?s { ?s :amount ?v FILTER (?v != 1250) }",
    "SELECT ?s { ?s :amount ?v FILTER NOT EXISTS { ?x :returned true FILTER (?x = ?s) } }",
    "SELECT ?v { ?s :amount ?v . { SELECT ?v { ?s :amount ?v } } }",
    "SELECT (COUNT(*) AS ?n) (SUM(?v) AS ?s) (MIN(?v) AS ?lo) (MAX(?v) AS ?hi) { ?s1 :amount ?v } GROUP BY ?v",
    "SELECT (AVG(?n) AS ?avg) (COUNT(?n) AS ?count) { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?n { 1 2 UNDEF } }",
    "SELECT (COUNT(DISTINCT ?n) AS ?count) (SUM(DISTINCT ?n) AS ?sum) { VALUES ?n { 1 1 2 } }",
    "SELECT ?g (COUNT(?s) AS ?n) { ?s :category ?g } GROUP BY ?g HAVING (COUNT(?s) > 1)",
    "SELECT ?n { VALUES ?n { -3 -1 0 1 } FILTER(?n <= -1) }",
    "SELECT ?a { VALUES ?a { \"abc\" \"xyz\" } FILTER(?a < \"b\") }",
    "SELECT ?s { ?s <urn:equal> ?s }",
    "SELECT ?v { ?s <urn:local> ?v FILTER(?v=1) }",
    "SELECT ?v { VALUES ?v { 1 UNDEF 2 } FILTER(!BOUND(?v) || ?v >= 2) }",
    "SELECT ?v { VALUES ?v { 1 UNDEF 2 } FILTER(!(?v < 2)) }",
    "SELECT (AVG(?v) AS ?avg) (COUNT(*) AS ?n) { VALUES ?v {} }",
    "SELECT ?x { VALUES ?x { 1 2 } FILTER EXISTS { VALUES ?y { 1 } FILTER (?x = ?y) } }",
];

#[test]
fn correlated_subqueries_require_substitution() {
    let mut doc = payments(1, 7).document;
    doc += "<urn:s3> <urn:payments:amount> \"5\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n";
    let graph = sparq_core::Graph::load_str(&doc, "ntriples").unwrap();
    let ask = req("ASK { ?s :amount ?v FILTER(?s = <urn:s1>) FILTER EXISTS { SELECT ?a { ?s :returned ?a } } }", 1);
    assert!(!sparq_engine::ask(&graph, &ask.query).unwrap());
    assert!(matches!(
        ask.admit(ask.verification_key),
        Err(Error::UnsupportedQuery)
    ));
    for (q, expected) in [
        ("SELECT ?s { ?s :amount ?v FILTER EXISTS { { SELECT ?s WHERE { ?s :returned ?a } } } }", 1),
        ("SELECT ?s { ?s :amount ?v FILTER NOT EXISTS { SELECT ?a { ?s :returned ?a } } }", 3),
        ("SELECT ?x { VALUES ?x {1 2} FILTER EXISTS { {SELECT ?y { VALUES ?y {1} FILTER(?y = ?x)}} } }", 1),
        ("SELECT ?s { ?s :amount ?v FILTER EXISTS { { SELECT ?a WHERE { ?s :account ?a } } } }", 3),
    ] {
        let r = req(q, 1);
        assert_eq!(sparq_engine::query(&graph, &r.query).unwrap().rows.len(), expected, "{q}");
        assert!(matches!(r.admit(r.verification_key), Err(Error::UnsupportedQuery)), "{q}");
    }
}

#[test]
fn differential_algebra() {
    let doc = payments(1, 7);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let c = Imported::import(&doc).unwrap();
    for &q in CASES {
        let r = req(q, 1);
        let p = evaluate(&r, &[&c]);
        compare_expressions(&r, &graph, &p);
    }
}

#[test]
fn every_operator_constrained() {
    let alternate = Imported::import(&payments(2, 7)).unwrap();
    let doc = payments(1, 7);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let c = Imported::import(&doc).unwrap();
    for &q in CASES {
        let r = req(q, 1);
        let t = local(r.shape().unwrap());
        let mut p = evaluate(&r, &[&c]);
        compare_expressions(&r, &graph, &p);
        assert!(valid(&t, p.clone()), "{q}");
        // A different issuer and issuance salt must fit the identical matrix
        // and public result layout.
        let other = evaluate(&r, &[&alternate]);
        assert_eq!(other.statement.release.select, p.statement.release.select);
        assert_eq!(other.statement.answer, p.statement.answer);
        assert_eq!(other.statement.release.words, p.statement.release.words);
        assert!(valid(&t, other), "{q}");
        if let Some(s) = p.statement.release.select.clone() {
            if !s.rows.is_empty() {
                let mut m = p.clone();
                let words = &mut m.statement.release.words;
                let program = m.statement.shape.program.as_ref().unwrap();
                let width = program.run_width();
                let at = words.len() - width * program.limit;
                words[at + usize::from(width > 1)] += Fr::from(50);
                assert!(!valid(&t, m), "{q}");
            }
            let mut changed = s;
            if !changed.rows.is_empty() {
                changed.rows.pop();
            } else {
                changed.rows.push(vec![None; changed.variables.len()]);
            }
            let prog = p.statement.shape.program.as_ref().unwrap();
            if let Ok(release) = prog.release(Some(changed)) {
                p.statement.release = release;
            } else {
                p.statement.answer = !p.statement.answer;
            }
        } else {
            p.statement.answer = !p.statement.answer;
        }
        assert!(!valid(&t, p), "{q}");
    }
}

#[test]
fn masks_and_absence() {
    for mask in 0..8 {
        let doc = payments(1, mask);
        let c = Imported::import(&doc).unwrap();
        let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
        for q in CASES {
            let r = req(q, 1);
            let p = evaluate(&r, &[&c]);
            compare_expressions(&r, &graph, &p);
            if *q == B {
                assert_eq!(p.statement.answer, mask & 6 != 0);
            }
        }
    }
}
#[test]
fn table_and_multiplicity() {
    let c = Imported::import(&payments(1, 7)).unwrap();
    let r = req(C, 1);
    let t = local(r.shape().unwrap());
    let p = evaluate(&r, &[&c]);
    assert!(valid(&t, p.clone()));
    let s = p.statement.release.select.clone().unwrap();
    assert_eq!(s.rows[0], s.rows[1]);
    assert_ne!(s.rows[1], s.rows[2]);
    for i in 0..6 {
        let mut m = p.clone();
        m.slots[0].table.pages[2][0][i] += Fr::from(1);
        assert!(!valid(&t, m));
    }
    for i in 0..5 {
        let mut m = p.clone();
        m.slots[0].table.roots[i] += Fr::from(1);
        assert!(!valid(&t, m));
    }
    for change in [
        |m: &mut Relation| m.slots[0].date_digest += Fr::from(1),
        |m: &mut Relation| m.slots[0].count += 1,
        |m: &mut Relation| m.statement.release.labels.push(Fr::from(7)),
        |m: &mut Relation| m.slots[0].table.pages[2][1] = Default::default(),
        |m: &mut Relation| m.slots[0].table.pages[2][7][3] = Fr::from(1),
        |m: &mut Relation| m.statement.release.words[3] += Fr::from(1),
        |m: &mut Relation| m.statement.release.words[4] -= Fr::from(1),
        |m: &mut Relation| m.statement.release.words[5] += Fr::from(1),
        |m: &mut Relation| m.statement.release.words[0] += Fr::from(1),
    ] {
        let mut m = p.clone();
        change(&mut m);
        assert!(!valid(&t, m));
    }
    let mut m = p.clone();
    let mut swapped = s;
    swapped.rows[1] = swapped.rows[2].clone();
    m.statement.release = r
        .shape()
        .unwrap()
        .program
        .unwrap()
        .release(Some(swapped))
        .unwrap();
    assert!(!valid(&t, m));
    let mut small = r.clone();
    small.max_results = 2;
    let plan = small.admit(small.verification_key).unwrap();
    assert!(matches!(
        Relation::select(&small, &plan, &[&c], &Inputs::default()),
        Err(Error::TooManyRows)
    ));
}

#[test]
fn admission_and_shape() {
    assert_expected_prover();
    for (q, ok) in [
        ("ASK { ?s ?p ?o }", true),
        ("SELECT ?s ?p { ?s ?p ?o }", true),
        ("SELECT * { ?s ?p ?o }", false),
        ("ASK FROM <urn:x> { ?s ?p ?o }", false),
        ("ASK { SERVICE <urn:x> { ?s ?p ?o } }", false),
        ("SELECT * { ?s ?p ?o } ORDER BY ?p", false),
        ("SELECT * { ?s ?p ?o } LIMIT 1", false),
        (
            "SELECT * { VALUES (?s ?p ?o) { (1 2 3) (4 5 6) } } LIMIT 1",
            true,
        ),
        ("SELECT DISTINCT ?x { ?s ?p ?x }", true),
        ("ASK { ?s ?p ?x . ?x ?a ?b . ?b ?c ?d }", false),
        ("ASK { ?s ?p ?x FILTER(RAND() > 0.5) }", false),
        ("ASK { ?s ?p ?x FILTER(?x <= 4) }", false),
        (
            r#"ASK { ?s ?p ?x FILTER(?x <= "invalid"^^<http://www.w3.org/2001/XMLSchema#date>) }"#,
            false,
        ),
    ] {
        assert_eq!(Plan::lower(q).is_ok(), ok, "{q}");
    }
    let a = req("SELECT ?n { ?x :amount ?n FILTER(?n > 5) }", 1);
    let b = req("SELECT ?v { ?y :amount ?v FILTER(?v > 50) }", 1);
    assert_eq!(a.shape().unwrap(), b.shape().unwrap());
    for q in [
        "SELECT ?n { ?x :amount ?n FILTER(?n < 5) }",
        "SELECT ?n { ?x :category ?n FILTER(?n > 5) }",
        "SELECT ?n { ?n :amount ?n FILTER(?n > 5) }",
    ] {
        assert_ne!(a.shape().unwrap(), req(q, 1).shape().unwrap());
    }
    let c = payments(1, 7);
    let mut overflow = c.document;
    for i in 3..9 {
        overflow += &format!("<urn:s{i}> <urn:payments:amount> <urn:o> .\n");
    }
    assert!(columns::issue(
        &overflow,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [1; 32]
    )
    .is_err());
}

#[test]
fn scoped_merge() {
    let docs = [payments(1, 7), payments(2, 3)];
    let wallet = docs.each_ref().map(|d| Imported::import(d).unwrap());
    let ds = columns::dataset(&[&docs[0], &docs[1]], &[8; 32], METHOD).unwrap();
    let nq = ds.iter().map(|q| format!("{q} .\n")).collect::<String>();
    let graph = sparq_core::Graph::load_dataset(&nq, "nquads").unwrap();
    let queries = [
        D,
        C,
        "SELECT ?v { GRAPH ?g { ?s :amount ?v } }",
        "SELECT ?v ?n { GRAPH ?g { { SELECT ?v (COUNT(*) AS ?n) { ?s :amount ?v } GROUP BY ?v } } }",
        "SELECT ?i { GRAPH ?g { ?s :category ?v } GRAPH <https://w3id.org/sparq/vcq#verifiedIssuers> { ?g <https://w3id.org/sparq/vcq#verifiedIssuer> ?i } }",
        "SELECT ?v { ?b <urn:local> ?v }",
        "SELECT ?b { ?b <urn:local> ?v }",
    ];
    for q in queries {
        let r = req(q, 2);
        let mut p = evaluate(&r, &[&wallet[0], &wallet[1]]);
        let t = local(r.shape().unwrap());
        assert!(valid(&t, p.clone()), "{q}");
        if q.starts_with("SELECT ?b") {
            let s = p.statement.release.select.as_ref().unwrap();
            assert_eq!(s.rows.len(), 2);
            assert_ne!(s.rows[0], s.rows[1]);
            assert_eq!(s.rows[0][0].as_ref().unwrap().to_string(), "_:b0");
            let reverse = evaluate(&r, &[&wallet[1], &wallet[0]]);
            assert_eq!(
                &reverse.statement.release.select,
                &p.statement.release.select
            );
            p.statement.release.labels[1] = p.statement.release.labels[0];
            assert!(!valid(&t, p));
        } else {
            compare(&r, &graph, &p);
            if q == D {
                assert_eq!(p.statement.release.select.as_ref().unwrap().rows.len(), 2);
                p.slots[0].table.pages[4][0][0] += Fr::from(1);
                assert!(!valid(&t, p));
            }
        }
    }
}

// Pin both single-credential projection and multi-credential aggregation.
// A change in either digest calls for an explicit setup migration decision.
#[test]
fn ordered_program_matrices_match_the_profile() {
    let (mut got, mut want) = (vec![], vec![]);
    for (query, slots, limit, digest) in [
        (
            C,
            1,
            8,
            [
                230, 203, 117, 44, 102, 27, 79, 38, 191, 139, 161, 102, 66, 255, 175, 237, 183,
                169, 95, 64, 22, 15, 21, 34, 47, 31, 18, 150, 52, 97, 14, 205,
            ],
        ),
        (
            D,
            4,
            64,
            [
                5, 182, 201, 202, 232, 35, 111, 199, 250, 71, 152, 58, 91, 110, 162, 20, 193, 132,
                24, 106, 211, 94, 127, 33, 140, 24, 191, 67, 191, 87, 99, 206,
            ],
        ),
    ] {
        let mut r = req(query, slots);
        r.min_credentials = slots;
        r.max_results = limit;
        r.max_bytes = 1 << 18;
        r.issuers.truncate(1);
        // Compare every pin at once so one run reports all of them.
        got.push(local(r.shape().unwrap()).digest());
        want.push(digest);
    }
    assert_eq!(got, want);
}

// The matrices of a template with a minted node as object.
#[test]
fn a_minted_object_keeps_its_matrices() {
    let r = req("CONSTRUCT { ?s :of _:b } WHERE { ?s :amount ?v }", 1);
    let digest = crate::artifacts::raw_matrix_digest(r.shape().unwrap());
    assert_eq!(
        digest,
        [
            236, 95, 207, 177, 20, 90, 155, 84, 40, 226, 93, 11, 226, 111, 117, 253, 13, 3, 184,
            168, 126, 244, 56, 52, 97, 215, 179, 32, 150, 171, 113, 223
        ]
    );
}

#[test]
fn first_request_checks_local_matrices_before_selection() {
    let mut r = req(B, 1);
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let key = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let refuse = |bad: &Approved, request: &Request| {
        assert!(matches!(
            bad.prove(
                request,
                &request.domain,
                &[],
                |_| panic!("selected before checking matrices"),
                |_, _| panic!("unexpected release")
            ),
            Err(Error::Refused)
        ));
    };
    // A fresh synthesis for identical inputs would silently mask this
    // substitution of the local template after approval.
    let mut swapped = key.clone();
    swapped.template = TEMPLATE.clone();
    refuse(&swapped, &r);
    let mut bad_digest = key.clone();
    bad_digest.matrix_digest[0] ^= 1;
    refuse(&bad_digest, &r);

    let mut other = r.clone();
    other.query = other.query.replace("true", "false");
    assert_eq!(r.shape().unwrap(), other.shape().unwrap());
    // A different source on an empty cache must synthesize that
    // source, even with a self-consistent substituted template.
    swapped.matrix_digest = swapped.template.digest();
    let (_, sources) = crate::artifacts::observe_local(|| refuse(&swapped, &other));
    assert_eq!(sources, [Some(other.query.clone())]);
    let doc = payments(1, 1);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let wallet = [Imported::import(&doc).unwrap()];
    let prove = |req: &Request| {
        let e = key
            .prove(req, &req.domain, &wallet, |_| Some(0), |_, _| true)
            .unwrap();
        owner.verify(req, &e).unwrap();
        assert_eq!(e.answer, sparq_engine::ask(&graph, &req.query).unwrap());
        e
    };
    // These queries have the same matrix digest. Check the actual input
    // to synthesis, including a return to the original after a cache miss.
    let comparisons = || key.comparisons.load(std::sync::atomic::Ordering::Relaxed);
    let before = comparisons();
    let ((first, second), sources) = crate::artifacts::observe_local(|| {
        let first = prove(&r);
        assert_eq!(comparisons(), before + 1);
        let second = prove(&other);
        assert_eq!(comparisons(), before + 2);
        let previous = key.validated(&other).unwrap();
        let mut next = other.clone();
        next.challenge[0] ^= 1;
        let fresh = key.validated(&next).unwrap();
        assert!(!std::sync::Arc::ptr_eq(&previous, &fresh));
        assert_eq!(fresh.program.as_ref().unwrap().source, other.query);
        assert_eq!(comparisons(), before + 2);
        let back = key.validated(&r).unwrap();
        assert_eq!(back.program.as_ref().unwrap().source, r.query);
        assert_eq!(comparisons(), before + 3);
        (first, second)
    });
    assert_eq!(sources, [Some(other.query.clone())]);
    // The clones now share a populated cache for r. A different source
    // must check its fresh synthesis against this approval's digest,
    // even when the cached digest would match the new synthesis.
    let populated = comparisons();
    refuse(&bad_digest, &other);
    assert_eq!(comparisons(), populated + 1);
    refuse(&swapped, &other);
    assert_eq!(comparisons(), populated + 2);
    assert_ne!(first.answer, second.answer);
    assert_eq!(first.proof.len(), second.proof.len());
    assert!(owner.verify(&r, &second).is_err());
    assert!(owner.verify(&other, &first).is_err());
}

struct Once(std::sync::Mutex<bool>);
impl service::AcceptOnce for Once {
    fn accept_once(&self, _: Digest, _: u64, _: u64) -> Result<()> {
        if std::mem::replace(&mut *self.0.lock().unwrap(), true) {
            Err(Error::Replay)
        } else {
            Ok(())
        }
    }
}

#[test]
fn canonical_json_construct_round_trip() {
    check_result_encoding(
        r#"CONSTRUCT { <urn:item> :cost ?v . <urn:item> :title "pay"@en }
           WHERE { ?s :amount ?v }"#,
        &[
            (
                r#"{"@type":"http://www.w3.org/2001/XMLSchema#decimal","@value":"1250.00"}"#,
                r#"{"@value":"1250.00","@type":"http://www.w3.org/2001/XMLSchema#decimal"}"#,
            ),
            (
                r#"{"@language":"en","@value":"pay"}"#,
                r#"{"@value":"pay","@language":"en"}"#,
            ),
        ],
    );
}

#[test]
fn canonical_json_numeric_variable_names_and_utf8() {
    let expected = include_str!("select-numeric-vars.json")
        .strip_suffix('\n')
        .unwrap();
    // Rebuilding a JavaScript object can restore numeric key order.
    let numeric = r#"{"head":{"vars":["2","10"]},"results":{"bindings":[{"2":{"type":"literal","value":"two"},"10":{"type":"literal","value":"é"}}]}}"#;
    let escaped = expected.replace('é', r"\u00e9");
    check_result_encoding(
        r#"SELECT ?2 ?10 WHERE { VALUES (?2 ?10) { ("two" "é") } }"#,
        &[(expected, numeric), (expected, &escaped)],
    );
}

fn check_result_encoding(query: &str, edits: &[(&str, &str)]) {
    use service::StoredRequest;
    let mut r = req(query, 1);
    let credential = payments(1, 1);
    let wallet = [Imported::import(&credential).unwrap()];
    let graph = sparq_core::Graph::load_str(&credential.document, "ntriples").unwrap();
    let relation = evaluate(&r, &[&wallet[0]]);
    compare(&r, &graph, &relation);

    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let stored = StoredRequest::create(r.clone(), &owner, [9; 32]).unwrap();
    StoredRequest::check_profile(stored.bytes()).unwrap();
    let key = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let local = StoredRequest::read(stored.bytes(), r.issuers.clone(), &key).unwrap();
    let wire = local
        .present(&key, &r.domain, &wallet, Clock::new(4).slot(), |_| Some(0))
        .unwrap();
    let text = std::str::from_utf8(&wire).unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&wire).unwrap();
    let once = Once(Default::default());
    // Only the encoding changes. Refusal must leave the session usable.
    for &(canonical, alternate) in edits {
        assert_eq!(text.matches(canonical).count(), 1);
        let bad = text.replacen(canonical, alternate, 1);
        assert_ne!(bad, text);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&bad).unwrap(),
            parsed
        );
        assert_eq!(
            stored.verify(&owner, bad.as_bytes(), &r.domain, &once),
            Err(Error::Encoding)
        );
    }
    let accepted = stored.verify(&owner, &wire, &r.domain, &once).unwrap();
    assert_eq!(accepted.graph, relation.statement.release.graph);
    assert_eq!(accepted.select, relation.statement.release.select);
    assert_eq!(
        stored.verify(&owner, &wire, &r.domain, &once),
        Err(Error::Replay)
    );
}

#[test]
fn exchange_and_layout() {
    check_exchanges(&[
        (B, [1, 0]),
        (D, [7, 7]),
        (ORDER, [7, 7]),
        (GRAPH, [7, 7]),
        (EMPTY_GRAPH, [7, 0]),
        (MATH, [7, 7]),
        (TEXT, [7, 7]),
        (TIME, [7, 7]),
        (PATH, [7, 7]),
    ]);
}

#[test]
fn duplicate_select_exchange_matches_engine() {
    check_exchanges(&[(C, [7, 7])]);
}

fn check_exchanges(cases: &[(&str, [u8; 2])]) {
    use service::StoredRequest;
    for &(q, masks) in cases {
        let mut r = breadth_request(q);
        let setup = Setup::generate_for(&r).unwrap();
        let owner = setup.verifier().unwrap();
        r.verification_key = owner.digest();
        let mut cache = HolderCache::default();
        let bytes = setup.encode();
        let stored = StoredRequest::create(r.clone(), &owner, [9; 32]).unwrap();
        StoredRequest::check_profile(stored.bytes()).unwrap();
        let key = cache.prefetch(owner.digest(), &bytes).unwrap();
        if q == C {
            // Equivalent source text permits a second canonical artifact
            // under the same verifier pin. Each hit must retain its own key.
            let mut alternate = bytes.clone();
            let start = bytes
                .windows(r.query.len())
                .position(|s| s == r.query.as_bytes())
                .unwrap();
            alternate[start] = b'p'; // PREFIX is case-insensitive.
            let pin = owner.digest();
            let second = cache.prefetch(pin, &alternate).unwrap();
            assert_ne!(key.artifact_digest, second.artifact_digest);
            assert!(!std::sync::Arc::ptr_eq(&key.pk, &second.pk));
            for (blob, expected) in [(&bytes, &key), (&alternate, &second)] {
                let hit = cache.prefetch(pin, blob).unwrap();
                assert!(std::sync::Arc::ptr_eq(&expected.pk, &hit.pk));
            }
            assert!(cache.evict(pin));
            assert_eq!(cache.retained_bytes(), 0);
        }
        let local = StoredRequest::read(stored.bytes(), r.issuers.clone(), &key).unwrap();
        let store = Once(Default::default());
        let mut layouts = vec![];
        let credentials = [0, 1].map(|i| breadth_credential(q, i as u8 + 1, masks[i]));
        assert_ne!(credentials[0].document, credentials[1].document, "{q}");
        for (i, credential) in credentials.iter().enumerate() {
            let wallet = [Imported::import(credential).unwrap()];
            let wire = local
                .present(
                    &key,
                    &r.domain,
                    &wallet,
                    crate::tests::Clock::new(4).slot(),
                    |_| Some(0),
                )
                .unwrap();
            let doc: serde_json::Value = serde_json::from_slice(&wire).unwrap();
            if q == B {
                assert_eq!(doc["result"]["boolean"], false);
            }
            for field in ["inputCommitment", "requestDigest", "result", "proof"] {
                let mut bad = doc.clone();
                bad[field] = serde_json::Value::Null;
                assert!(stored
                    .verify(&owner, bad.to_string().as_bytes(), &r.domain, &store)
                    .is_err());
            }
            if i == 0 {
                if matches!(q, B | C | D | GRAPH) {
                    crate::prover::cross_verify(&key, &r, &[&wallet[0]], &Inputs::default());
                }
                let e = key
                    .prove(&r, &r.domain, &wallet, |_| Some(0), |_, _| true)
                    .unwrap();
                owner.verify(&r, &e).unwrap();
                if q == C {
                    use sha2::{Digest as _, Sha256};
                    let pin = Sha256::digest(&bytes).into();
                    let restored = VerifierKey::register_own(&bytes, pin).unwrap();
                    assert_eq!(restored.digest(), owner.digest());
                    restored.verify(&r, &e).unwrap();
                }
                for offset in [0, 32, 96] {
                    let mut altered = e.clone();
                    altered.proof[offset] ^= 1;
                    assert!(owner.verify(&r, &altered).is_err());
                }
                let mut changed = r.clone();
                changed.challenge[3] ^= 1;
                assert!(owner.verify(&changed, &e).is_err());
                let mut wrong = r.clone();
                wrong.query = req(if q == C { D } else { C }, 1).query;
                assert!(owner.verify(&wrong, &e).is_err());
                assert!(key
                    .prove(
                        &wrong,
                        &r.domain,
                        &wallet,
                        |_| panic!("shape before selection"),
                        |_, _| true
                    )
                    .is_err());
                if q == B {
                    let mut alternate = r.clone();
                    alternate.query = alternate.query.replace("true", "false");
                    let positive = key
                        .prove(&alternate, &r.domain, &wallet, |_| Some(0), |_, _| true)
                        .unwrap();
                    assert!(positive.answer);
                    assert!(owner.verify(&r, &positive).is_err());
                }
                if let Some(g) = &e.graph {
                    let mut changed = e.clone();
                    changed.graph =
                        Some(Construct::from_nquads("<urn:a> <urn:b> <urn:c> .\n").unwrap());
                    assert!(owner.verify(&r, &changed).is_err());
                    assert_ne!(changed.graph, e.graph);
                    if g.is_empty() {
                        assert!(!e.answer);
                        assert_eq!(doc["resultGraph"]["@graph"], serde_json::json!([]));
                    } else {
                        assert!(
                            Construct::from_nquads(&format!("{}{}", g.nquads(), g.nquads()))
                                .is_err()
                        );
                    }
                    for key in ["@id", "urn:payments:copy"] {
                        let mut bad = doc.clone();
                        if g.is_empty() {
                            bad["resultGraph"]["@graph"] = serde_json::json!([{}]);
                        } else {
                            bad["resultGraph"]["@graph"][0][key] = serde_json::Value::Null;
                        }
                        assert!(stored
                            .verify(&owner, bad.to_string().as_bytes(), &r.domain, &store)
                            .is_err());
                    }
                }
                if e.select.is_some() {
                    for change in [
                        |s: &mut Select| {
                            s.rows.remove(0);
                        },
                        |s: &mut Select| s.rows.push(s.rows[0].clone()),
                        |s: &mut Select| s.rows[0][0] = None,
                        |s: &mut Select| s.variables[0].push('x'),
                        |s: &mut Select| {
                            if s.rows.len() > 1 {
                                s.rows.reverse()
                            } else {
                                s.rows.clear()
                            }
                        },
                    ] {
                        let mut altered = e.clone();
                        change(altered.select.as_mut().unwrap());
                        assert_ne!(altered.select, e.select, "{q}");
                        assert!(owner.verify(&r, &altered).is_err());
                    }
                }
                let accepted = stored.verify(&owner, &wire, &r.domain, &store).unwrap();
                assert_eq!(accepted.select, e.select);
                if q == C {
                    let graph =
                        sparq_core::Graph::load_str(&credential.document, "ntriples").unwrap();
                    let plain = sparq_engine::query(&graph, &r.query).unwrap();
                    let selected = accepted.select.as_ref().unwrap();
                    assert_eq!(selected.variables, ["v"]);
                    assert_eq!(bag(&selected.rows), bag(&plain.rows));
                    let expected = ["1250.00", "1250.00", "1310.50"].map(|v| {
                        vec![Some(
                            oxrdf::Literal::new_typed_literal(v, oxrdf::vocab::xsd::DECIMAL).into(),
                        )]
                    });
                    assert_eq!(bag(&selected.rows), bag(&expected));
                }
                assert_eq!(accepted.graph, e.graph);
                assert_eq!(accepted.answer, e.answer);
            } else {
                // The second wallet also verifies against the same challenge
                // with isolated acceptance state.
                let isolated = Once(Default::default());
                stored.verify(&owner, &wire, &r.domain, &isolated).unwrap();
            }
            assert_eq!(
                stored.verify(&owner, &wire, &r.domain, &store),
                Err(Error::Replay)
            );
            layouts.push((wire.len(), doc));
        }
        let [(n, x), (m, y)] = layouts.as_slice() else {
            unreachable!()
        };
        assert_eq!(n, m);
        assert_eq!(x["result"], y["result"]);
        assert_ne!(x["proof"]["proofValue"], y["proof"]["proofValue"]);
        assert_ne!(x["inputCommitment"], y["inputCommitment"]);
        let public = |value: &serde_json::Value| {
            let mut visible = value.clone();
            visible["inputCommitment"] = serde_json::Value::Null;
            visible["proof"]["proofValue"] = serde_json::Value::Null;
            visible
        };
        assert_eq!(public(x), public(y), "{q}");
    }
}

const ORDER: &str = "SELECT DISTINCT ?s { ?s :amount ?v } ORDER BY DESC(?v) ASC(?s) LIMIT 2";
const EMPTY_GRAPH: &str = "CONSTRUCT { ?s :copy ?v } WHERE { ?s :amount ?v FILTER(?v < 0) }";
const GRAPH: &str =
    "CONSTRUCT { _:r :copy ?v . _:r :source ?s . <urn:all> :value ?v } WHERE { ?s :amount ?v }";
const MATH: &str = "SELECT (ROUND(?v / 2) AS ?n) (ABS(0 - ?v) AS ?a) { ?s :amount ?v } ORDER BY ?v";
const TEXT: &str = r#"SELECT (UCASE(?s) AS ?u) (STRLEN(?s) AS ?l) { VALUES ?s {"xyz" "xy"} FILTER(CONTAINS(?s,"y")) }"#;
const TIME: &str = r#"SELECT (YEAR(?d) AS ?y) (HOURS(?d) AS ?h) (TZ(?d) AS ?z) (TIMEZONE(?d) AS ?t) { VALUES ?d {"2024-02-29T11:08:09-05:30"^^<http://www.w3.org/2001/XMLSchema#dateTime>} }"#;
const PATH: &str = "SELECT ?a { <urn:s0> :account+ ?a }";
const MORE:&[&str]=&[
    r#"SELECT (GROUP_CONCAT(DISTINCT ?s; SEPARATOR=":") AS ?a) {VALUES ?s {"" "a" "a" "b"}}"#,
    "SELECT ?x { VALUES ?x { 3 1 2 } } OFFSET 9",
    "SELECT (SAMPLE(?x) AS ?s) { VALUES ?x { 3 3 } }",
    ORDER,GRAPH,MATH,TEXT,TIME,PATH,EMPTY_GRAPH,
    "CONSTRUCT {} WHERE {}",
    "CONSTRUCT { ?s :copy ?v } WHERE { VALUES ?s { 1 } }",
    "SELECT ?x { FILTER EXISTS { <urn:s0> :account <urn:a0> } {SELECT ?x {VALUES ?x {3 1 2}} ORDER BY ?x}} LIMIT 1",
    r#"SELECT ?x { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?x { false true "b" "a" } } ORDER BY ?x"#,
    r#"SELECT ?x { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?x { "a" true "b" false 5 } } ORDER BY ?x LIMIT 3"#,
    r#"SELECT ?x { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?x { "a"@fr "b" "2024-01-01"^^<http://www.w3.org/2001/XMLSchema#date> "2024-01-01T00:00:00Z"^^<http://www.w3.org/2001/XMLSchema#dateTime> true false 1 } } ORDER BY ?x"#,
    r#"SELECT (LANGMATCHES("EN"@fr, "en") AS ?a) (LANGMATCHES("en","*"@fr) AS ?b) {}"#,
    r#"SELECT (+?x AS ?p) { VALUES ?x { 1.50 "01"^^<http://www.w3.org/2001/XMLSchema#integer> "a" } }"#,
    r#"SELECT ((?x = ?y) AS ?e) ((?y != ?x) AS ?n) { VALUES (?x ?y) { ("2024-01-01"^^<http://www.w3.org/2001/XMLSchema#date> "2024-01-01T00:00:00"^^<http://www.w3.org/2001/XMLSchema#dateTime>) } }"#,
    "SELECT ?x { VALUES ?x {1 2 3} FILTER(?x IN (1,2,3,1/0)) }",
    "SELECT (IF(?x=0,0,1/?x) AS ?n) { VALUES ?x {0 1} }",
    r#"SELECT (<http://www.w3.org/2001/XMLSchema#integer>(?x) AS ?n) (<http://www.w3.org/2001/XMLSchema#boolean>(?x) AS ?b) { VALUES ?x {-2.5 0 2 true} }"#,
    r#"SELECT (STRDT("thing",:kind) AS ?s) (SUBSTR("abc",1.6,1.4) AS ?t) {}"#,
    r#"SELECT (GROUP_CONCAT(DISTINCT ?s; SEPARATOR=":") AS ?a) { FILTER EXISTS { <urn:s0> :account <urn:a0> } VALUES ?s {"" "a" "a" "b"}}"#,
    r#"SELECT (REPLACE(?s,"a","b") AS ?r) (ENCODE_FOR_URI(?s) AS ?e) {VALUES ?s {"aa" "a ?" "abb" "xyz"} FILTER(REGEX(?s,"^a"))}"#,
    r#"SELECT (STRLANG(?s,"en") AS ?t) { VALUES ?s {"a" "b"} BIND(STRLANG(?s,"en-GB") AS ?l) FILTER(LANGMATCHES(LANG(?l),"EN")) }"#,
    r#"SELECT (SHA256("abc") AS ?x) (SHA384("abc") AS ?y) (SHA512("abc") AS ?z) (IRI("urn:a") AS ?a) {}"#,
    r#"SELECT (STRLEN(?n) AS ?l) (STRBEFORE(?n," ") AS ?b) { ?s <https://schema.org/name> ?n FILTER(STRSTARTS(?n,"A")) }"#,
    r#"SELECT (YEAR(?v) AS ?y) (TZ(?v) AS ?z) { ?s <https://www.w3.org/2018/credentials#validFrom> ?v }"#,
    "SELECT REDUCED ?x { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?x { 3 3 2 2 } } ORDER BY ?x",
    "SELECT ?s { ?s :amount ?v } ORDER BY DESC(?v) ASC(?s) OFFSET 1 LIMIT 1",
    "SELECT ?x { FILTER EXISTS { <urn:s0> :account <urn:a0> }  { SELECT ?x { VALUES ?x { 2 3 1 } } ORDER BY ?x LIMIT 2 } }",
    "SELECT ?x { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?x { 3 1 2 } } OFFSET 9",
    "SELECT ?x { VALUES ?x { 1 UNDEF 2 } } ORDER BY ?x LIMIT 2",
    "ASK { ?s :amount ?v } LIMIT 0",
    "ASK { ?s :amount ?v } OFFSET 3",
    "SELECT ?n { VALUES ?n { 3 1 1 2 } } ORDER BY DESC(?n) LIMIT 2 OFFSET 1",
    "SELECT DISTINCT ?x { VALUES ?x { 1 1 1.0 1.00 UNDEF UNDEF } }",
    "SELECT (SAMPLE(?x) AS ?s) { FILTER EXISTS { <urn:s0> :account <urn:a0> }  VALUES ?x { 3 3 } }",
    "SELECT ?s { ?s ^:account <urn:s0> }",
    "SELECT ?v { <urn:a0> ^:account/:amount ?v }",
    "SELECT ?a { <urn:s0> (:account|:amount) ?a }",
    "SELECT ?a { <urn:s0> !(:amount|:returned) ?a }",
    "SELECT ?a { <urn:s0> :account? ?a }",
    "SELECT ?a { <urn:s0> :account* ?a }",
    "SELECT ?s { ?s :account+ <urn:a0> }",
    "SELECT ?x { <urn:absent> :account* ?x }",
    "SELECT (ABS(?x) AS ?a) (FLOOR(?x) AS ?f) (CEIL(?x) AS ?c) (ROUND(?x) AS ?r) { VALUES ?x { -1.5 2.5 -2 0 } }",
    "SELECT (-?x AS ?a) (+?x AS ?b) (?x * 3 AS ?m) (?x / 3 AS ?d) { VALUES ?x { -5 4 0 } }",
    "SELECT (COALESCE(1/?x, 5) AS ?n) (IF(?x>0,?x+1,?x-1) AS ?m) { VALUES ?x { 0 -1 3 } }",
    "SELECT (isIRI(?x) AS ?i) (isLiteral(?x) AS ?l) (isBlank(?x) AS ?b) (isNumeric(?x) AS ?n) { VALUES ?x { <urn:a> 2 true UNDEF } }",
    r#"SELECT (STR(?x) AS ?s) (LANG(?x) AS ?l) (DATATYPE(?x) AS ?t) {VALUES ?x { "abc"@en "déjà" <urn:x> }}"#,
    r#"SELECT (STRLEN(?s) AS ?n) (SUBSTR(?s,2,2) AS ?v) (STRBEFORE(?s,"é") AS ?b) (STRAFTER(?s,"é") AS ?a) {VALUES ?s { "déjà" "aébé" "xyz" }}"#,
    r#"SELECT (CONCAT(LCASE(?s),"!") AS ?v) {VALUES ?s { "AB" "ABC" "BC" } FILTER(STRSTARTS(?s,"A") && STRENDS(?s,"C"))}"#,
    r#"SELECT (DAY(?d) AS ?d1) (MONTH(?d) AS ?m) (MINUTES(?d) AS ?n) (SECONDS(?d) AS ?s) (TZ(?d) AS ?z) (TIMEZONE(?d) AS ?t) { VALUES ?d { "2024-02-29T11:08:09Z"^^<http://www.w3.org/2001/XMLSchema#dateTime> "2020-03-01T00:00:00"^^<http://www.w3.org/2001/XMLSchema#dateTime> } }"#,
    "CONSTRUCT { ?s :copy ?v . ?v :bad ?s . ?s ?v ?s . ?s :bad ?missing } WHERE { ?s :amount ?v }",
    "CONSTRUCT { <urn:x> :copy ?s } WHERE { ?s :amount ?v } ORDER BY DESC(?v) ?s LIMIT 1",
];

fn refuse_incomplete_order(r: &Request) {
    let plan = r.explain();
    assert_eq!(
        plan.first_failure.as_deref(),
        Some("ordered result has no complete tie order"),
        "{}",
        r.query
    );
    assert_eq!(plan.setup_bytes, 0);
    assert!(matches!(
        r.admit(r.verification_key),
        Err(Error::UnsupportedQuery)
    ));
}

// The arithmetic projection hides the sort key. Use a signed quantity
// scan for the engine comparison, constraint and exchange tests alike.
fn breadth_request(q: &str) -> Request {
    let mut r = req(q, 1);
    if q == MATH {
        for issuer in &mut r.issuers {
            issuer.schema = columns::NUMERIC_SCHEMA;
        }
    }
    r
}

fn breadth_credential(q: &str, i: u8, mask: u8) -> Credential {
    if q == MATH {
        windows::issue_page(
            "amount",
            i,
            &[
                (&format!("wallet{i}a"), "1250.00", "decimal"),
                (&format!("wallet{i}b"), "1310.50", "decimal"),
            ],
        )
    } else {
        payments(i, mask)
    }
}

#[test]
fn differential_breadth() {
    refuse_incomplete_order(&req(MATH, 1));
    let doc = payments(1, 7);
    let math = breadth_credential(MATH, 1, 7);
    for q in MORE {
        let r = breadth_request(q);
        let doc = if *q == MATH { &math } else { &doc };
        let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
        let c = Imported::import(doc).unwrap();
        let p = evaluate(&r, &[&c]);
        compare(&r, &graph, &p);
        if q.contains("ORDER BY") && !q.contains("{ { SELECT") {
            if let Some(s) = &p.statement.release.select {
                assert_eq!(
                    s.rows,
                    sparq_engine::query(&graph, &r.query).unwrap().rows,
                    "{q}"
                );
            }
        }
    }
}
#[test]
fn typed_refusals() {
    {
        let r = req("ASK { <urn:absent> (:account?)+ <urn:absent> }", 1);
        let doc = payments(1, 7);
        let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
        compare(
            &r,
            &sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap(),
            &p,
        );
        assert!(valid(&local(r.shape().unwrap()), p));
    }
    {
        let r = req("SELECT REDUCED ?v { ?s :amount ?v } ORDER BY ?s", 1);
        let doc = payments(1, 7);
        let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
        compare(
            &r,
            &sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap(),
            &p,
        );
        assert!(valid(&local(r.shape().unwrap()), p));
    }
    {
        let r = req("SELECT DISTINCT ?v { ?s :amount ?v } ORDER BY ?s", 1);
        let doc = payments(1, 7);
        let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
        compare(
            &r,
            &sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap(),
            &p,
        );
        assert!(valid(&local(r.shape().unwrap()), p));
    }
    for q in [
        "DESCRIBE <urn:x>",
        "SELECT * FROM <urn:x> WHERE {?s ?p ?o}",
        "ASK FROM NAMED <urn:x> { GRAPH ?g {} }",
        "ASK { SERVICE SILENT <urn:x> { ?s ?p ?o } }",
        "ASK { SERVICE <urn:x> {} }",
        "INSERT DATA { <urn:s> :p 3 }",
        "SELECT (1.5e2 * 1.5e1 AS ?v) {}",
        "SELECT (?x * ?x AS ?v) { VALUES ?x {0.000000000000000001} }",
        "SELECT (UCASE(?s) AS ?v) { VALUES ?s {'straße'} }",
        "SELECT (CONCAT('abcdefghijkl','m') AS ?v) {}",
        "SELECT (STR(?s) AS ?v) { VALUES ?s {<urn:longer-than-twelve>} }",
        "SELECT ?v { ?s :amount ?v } ORDER BY ('abcdefghijklmnop')",
    ] {
        assert_eq!(
            req(q, 1).shape().unwrap_err(),
            Error::UnsupportedQuery,
            "{q}"
        );
    }
    // These constants need no hidden bindings. The core proves just
    // the number of rows, including duplicate occurrences.
    for f in ["LANG(''@en-Latn-GB-x-long)", "LANG('x'^^:unknown)"] {
        let r = req(&format!("SELECT ({f} AS ?v) {{?s :amount ?x}}"), 1);
        assert!(r.explain().public_tail);
        let doc = payments(1, 7);
        let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
        compare(&r, &windows::reference(&[&doc]), &p);
        assert!(valid(&local(r.shape().unwrap()), p));
    }
    for f in [
        "RAND()",
        "NOW()",
        "UUID()",
        "STRUUID()",
        "BNODE()",
        "<urn:unknown>(1)",
        "MD5(?x)",
        "SHA1(?x)",
        "SHA256(?x)",
        "SHA384(?x)",
        "SHA512(?x)",
        "REGEX(?x,'A.*')",
        "REPLACE(?x,'a+','b')",
        "BNODE(?x)",
        "IRI(?x)",
        "STRDT(?x,:p)",
        "STRLANG(?x,?l)",
        "<http://www.w3.org/2001/XMLSchema#double>(?x)",
        "GROUP_CONCAT(?x;separator='abcdefghijklmnop')",
    ] {
        let q = format!("SELECT ({f} AS ?v) {{?s :amount ?x}}");
        assert_eq!(
            req(&q, 1).shape().unwrap_err(),
            Error::UnsupportedQuery,
            "{q}"
        );
    }
    let connected = req("CONSTRUCT {?s :x ?v} WHERE {?s :missing ?v}", 1);
    assert!(matches!(
        connected.admit(connected.verification_key),
        Err(Error::Capacity)
    ));
    let r = req("CONSTRUCT {<urn:out> :x ?v} WHERE {?s :missing ?v}", 1);
    let result = evaluate(&r, &[&imported(1, &[], false)]);
    assert!(!result.statement.answer);
    assert!(result.statement.release.graph.unwrap().is_empty());
}

#[test]
fn paths_cycles_and_scope() {
    let mut doc = licence(1, &[], false).document;
    for (s, p, o) in [
        ("a", "account", "b"),
        ("a", "account", "c"),
        ("c", "account", "d"),
        ("b", "account", "d"),
        ("d", "account", "a"),
        ("a", "category", "b"),
    ] {
        doc += &format!("<urn:{s}> <urn:payments:{p}> <urn:{o}> .\n");
    }
    let credential = columns::issue(
        &doc,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [3; 32],
    )
    .unwrap();
    let c = Imported::import(&credential).unwrap();
    let graph = sparq_core::Graph::load_str(&doc, "ntriples").unwrap();
    for q in [
        "SELECT ?v { <urn:a> :account/:account ?v }",
        "SELECT ?v { <urn:a> (:account|:category) ?v }",
        "SELECT ?v { <urn:a> !:returned ?v }",
        "SELECT ?v { <urn:a> :account+ ?v }",
        "SELECT ?v { <urn:d> ^:account* ?v }",
        "SELECT ?v { ?v :account+ ?v }",
        "SELECT ?v { ?v :account? <urn:a> }",
        "ASK { <urn:d> :account+ <urn:d> }",
        "ASK { <urn:d> :account+ <urn:z> }",
        "ASK { FILTER NOT EXISTS { <urn:d> :account+ <urn:z> } }",
        "ASK { <urn:absent> :account* <urn:absent> }",
    ] {
        let r = req(q, 1);
        compare(&r, &graph, &evaluate(&r, &[&c]));
    }
    let r = req("SELECT ?o {GRAPH ?g {<urn:a> :account+ ?o}}", 1);
    let ds = columns::dataset(&[&credential], &[8; 32], METHOD).unwrap();
    let nq = ds.iter().map(|q| format!("{q} .\n")).collect::<String>();
    compare(
        &r,
        &sparq_core::Graph::load_dataset(&nq, "nquads").unwrap(),
        &evaluate(&r, &[&c]),
    );
}

#[test]
fn closure_never_drops_excess_vertices() {
    let mut doc = licence(1, &[], false).document;
    for i in 0..=8 {
        doc += &format!(
            "<urn:s{i}> <urn:payments:category> <urn:o{i}> .
"
        );
        if i < 7 {
            continue;
        }
        let credential = columns::issue(
            &doc,
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [3; 32],
        )
        .unwrap();
        let graph = sparq_core::Graph::load_str(&credential.document, "ntriples").unwrap();
        let r = req("ASK { <urn:s0> :category+ <urn:o0> }", 1);
        assert!(sparq_engine::ask(&graph, &r.query).unwrap());
        let actual = evaluate(&r, &[&Imported::import(&credential).unwrap()]);
        assert!(actual.statement.answer);
        assert!(valid(&local(r.shape().unwrap()), actual));
        let unanchored = req("ASK { ?s :category+ ?o }", 1);
        assert!(matches!(
            unanchored.admit(unanchored.verification_key),
            Err(Error::Capacity)
        ));
    }
}

#[test]
fn breadth_constraints() {
    let c = Imported::import(&payments(1, 7)).unwrap();
    let d = Imported::import(&payments(2, 7)).unwrap();
    let docs = [1, 2].map(|i| breadth_credential(MATH, i, 7));
    assert_ne!(docs[0].document, docs[1].document);
    let math = docs.each_ref().map(|doc| Imported::import(doc).unwrap());
    for q in MORE {
        let r = breadth_request(q);
        let (c, d) = if *q == MATH {
            (&math[0], &math[1])
        } else {
            (&c, &d)
        };
        let p = evaluate(&r, &[c]);
        let t = local(r.shape().unwrap());
        assert!(valid(&t, p.clone()), "{q}");
        let other = evaluate(&r, &[d]);
        assert_eq!(
            p.statement.release.words, other.statement.release.words,
            "{q}"
        );
        assert_eq!(
            p.statement.release.graph, other.statement.release.graph,
            "{q}"
        );
        assert_eq!(
            p.statement.release.select, other.statement.release.select,
            "{q}"
        );
        assert!(valid(&t, other), "{q}");
        let mut flipped = p.clone();
        flipped.statement.answer = !p.statement.answer;
        assert!(!valid(&t, flipped), "{q}");
        let rel = &p.statement.release;
        let mut substituted = p.clone();
        if rel.select.is_some() || rel.graph.is_some() {
            let program = p.statement.shape.program.as_ref().unwrap();
            let width = program.run_width();
            let start = rel.words.len() - program.limit * width - 1;
            substituted.statement.release.words[start] += Fr::from(1);
            assert!(!valid(&t, substituted), "{q}");
            if p.statement.answer && width > 1 {
                let mut changed = p.clone();
                changed.statement.release.words[start + 2] += Fr::from(73);
                assert!(!valid(&t, changed), "{q}");
            }
        }
        if let Some(s) = &rel.select {
            let program = p.statement.shape.program.as_ref().unwrap();
            if program.ordered_result() && s.rows.len() > 1 && s.rows[0] != s.rows[1] {
                let mut reversed = s.clone();
                reversed.rows.swap(0, 1);
                match program.release(Some(reversed)) {
                    Err(Error::Encoding) => (),
                    Ok(mut output) => {
                        let mut bad = p.clone();
                        output.labels.clone_from(&rel.labels);
                        bad.statement.release = output;
                        assert!(!valid(&t, bad), "{q}");
                    }
                    Err(e) => panic!("{q}: {e:?}"),
                }
            }
        }
        if rel.graph.is_some() {
            let mut m = p.clone();
            // A graph without a blank node column has no labels.
            if let Some(label) = m.statement.release.labels.first_mut() {
                *label += Fr::from(1);
                assert!(!valid(&t, m), "{q}");
            }
        }
    }
}

#[test]
fn private_expression_bounds_do_not_truncate() {
    let mut doc = licence(1, &[], false).document;
    doc += r#"<urn:test> <urn:label> "thirteenbytes" .
<urn:test> <urn:unicode> "straße" .
<urn:test> <urn:small> "0.000000000000000001"^^<http://www.w3.org/2001/XMLSchema#decimal> .
"#;
    let signed = columns::issue(
        &doc,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [3; 32],
    )
    .unwrap();
    let c = Imported::import(&signed).unwrap();
    let mut long = req("SELECT (STRLEN(?x) AS ?n) { ?s <urn:label> ?x }", 1);
    long.checks.conditions = vec![Condition::ShortText];
    let plan = long.admit(long.verification_key).unwrap();
    assert_eq!(
        Relation::prepare(&long, &plan, &c).err(),
        Some(Error::OutsideConditions(Condition::ShortText))
    );
    for q in [
        "SELECT (UCASE(?x) AS ?n) { ?s <urn:unicode> ?x }",
        "SELECT (?x * ?x AS ?n) { ?s <urn:small> ?x }",
        "SELECT ?x { ?s <urn:label> ?x } ORDER BY ?x",
    ] {
        let r = req(q, 1);
        assert!(
            matches!(r.admit(r.verification_key), Err(Error::UnsupportedQuery)),
            "{q}"
        );
    }
    let graph = sparq_core::Graph::load_str(&doc, "ntriples").unwrap();
    for q in [
        "SELECT (STRLEN(?x) AS ?n) { ?s <https://schema.org/name> ?x }",
        "SELECT ?x { ?s <urn:label> ?x FILTER(?x = 'thirteenbytes') }",
        "SELECT (IF(false,UCASE(?x),'ok') AS ?n) { ?s <urn:unicode> ?x }",
    ] {
        let r = req(q, 1);
        compare(&r, &graph, &evaluate(&r, &[&c]));
    }
}

#[test]
fn selection_and_comparison_admission() {
    for q in [
        B,
        D,
        "ASK { ?s :account ?a MINUS { ?s :returned true } }",
        "SELECT (SUM(?v) AS ?n) { ?s :amount ?v }",
        "SELECT (AVG(?v) AS ?n) { ?s :amount ?v }",
        "ASK { OPTIONAL { ?s :account ?a } FILTER(!BOUND(?a)) }",
        "ASK { { SELECT ?s { ?s :amount ?v } LIMIT 1 } }",
        ORDER,
        "SELECT ?s { ?s :amount ?v } ORDER BY ?v ?s LIMIT 1",
        "CONSTRUCT { ?s :x 1 } WHERE { ?s :amount ?v } ORDER BY ?v ?s LIMIT 1",
        "SELECT (EXISTS { ?s :amount ?v } AS ?hit) WHERE {}",
    ] {
        let mut r = req(q, 1);
        assert!(r.admit(r.verification_key).is_ok(), "{q}");
        r.min_credentials = 0;
        assert!(
            matches!(r.admit(r.verification_key), Err(Error::InvalidRequest)),
            "{q}"
        );
    }
    let mut simple = req(C, 1);
    simple.min_credentials = 0;
    assert!(simple.admit(simple.verification_key).is_ok());
    for q in [
        "ASK { ?s ?p ?o FILTER (?o < 2) }",
        "ASK { ?s ?p ?o BIND(?o AS ?v) FILTER (?v >= 2) }",
        "SELECT (MIN(?o) AS ?m) { ?s ?p ?o }",
        "SELECT ?o { ?s ?p ?o } ORDER BY ?o",
    ] {
        assert!(
            matches!(Plan::lower(q), Err(Error::UnsupportedQuery)),
            "{q}"
        );
    }
    assert!(Plan::lower("ASK { ?s ?p ?o FILTER (sameTerm(?o, 2)) }").is_ok());
    for (lex, dt) in [
        ("100000000000", "integer"),
        ("nan", "decimal"),
        ("invalid", "boolean"),
        ("2024-02-30", "date"),
        ("NaN", "float"),
        ("12", "int"),
        ("bad", "dateTime"),
        ("P1D", "dayTimeDuration"),
    ] {
        let mut doc = licence(1, &[], false).document;
        doc += &format!("<urn:s> <urn:p> \"{lex}\"^^<http://www.w3.org/2001/XMLSchema#{dt}> .\n");
        assert!(
            columns::issue(
                &doc,
                &issuer(1).method,
                &keypair_from_seed(&[1; 32]),
                [2; 32]
            )
            .is_err(),
            "{dt}"
        );
    }
}

// Routing follows the released cells. The permutation still proves
// membership, leaving rank and adjacent tie order to reject the swap.
fn reject_reversed_pair(r: &Request, p: &Relation) {
    let t = local(r.shape().unwrap());
    let mut select = p.statement.release.select.clone().unwrap();
    assert_ne!(select.rows[0], select.rows[1]);
    assert!(valid(&t, repack(p, select.clone())));
    select.rows.swap(0, 1);
    let wrong = repack(p, select);
    assert!(!valid(&t, wrong), "{}", r.query);
}

#[test]
fn public_values_group_join() {
    let doc = payments(1, 7);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let numbers = |start: usize| {
        (start..start + 92)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(" ")
    };
    for (a, b) in [
        (
            format!("VALUES ?x {{ {} }}", numbers(0)),
            format!("VALUES ?x {{ {} }}", numbers(90)),
        ),
        (
            "VALUES (?x ?y) { (1 2) (1 2) (2 UNDEF) }".into(),
            "VALUES (?y ?x ?z) { (2 1 3) (4 2 5) }".into(),
        ),
    ] {
        let query = |body: &str| {
            req(
                &format!("SELECT ?x (COUNT(*) AS ?n) WHERE {{ {body} ?s :amount ?v }} GROUP BY ?x"),
                1,
            )
        };
        let original = query(&format!("{a} {b}"));
        let rewritten = query(&Plan::join_public_values(&a, &b).unwrap());
        if a.len() > 100 {
            assert!(matches!(
                original.admit(original.verification_key),
                Err(Error::Capacity)
            ));
        }
        let relation = check_expressions(&rewritten, &doc);
        compare(&original, &graph, &relation);
    }
}
