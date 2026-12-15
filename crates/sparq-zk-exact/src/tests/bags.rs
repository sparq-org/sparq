use super::*;
use crate::artifacts::local;
use checks::valid;
use oxrdf::Term;

const PREFIX: &str = "PREFIX : <urn:payments:> ";
const B: &str = "ASK { ?s :account ?a . ?s :amount ?v . FILTER NOT EXISTS { ?s :returned true } }";
const C: &str = "SELECT ?v { ?s :amount ?v }";
const D: &str = "SELECT ?g (COUNT(*) AS ?n) { ?s :category ?g } GROUP BY ?g";

fn payments(i: u8, mask: u8) -> Credential {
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
fn req(q: &str, slots: u8) -> Request {
    let mut r = request([1; 32]);
    r.query = format!("{PREFIX}{q}");
    r.max_results = 8;
    r.max_credentials = slots;
    r.max_bytes = 65536;
    r
}
fn evaluate(r: &Request, w: &[&Imported]) -> Relation {
    let plan = r
        .admit(r.verification_key)
        .unwrap_or_else(|e| panic!("{e:?} {}", r.query));
    Relation::select(r, &plan, w, &Inputs::default())
        .unwrap_or_else(|e| panic!("{e:?} {}", r.query))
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
fn compare(r: &Request, graph: &sparq_core::Graph, p: &Relation) {
    if let Some(s) = &p.statement.release.select {
        let plain = sparq_engine::query(graph, &r.query).unwrap();
        assert_eq!(
            s.variables,
            plain.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>()
        );
        assert_eq!(bag(&s.rows), bag(&plain.rows), "{}", r.query);
        assert_eq!(Select::read(&s.json()).unwrap(), *s);
    } else {
        assert_eq!(
            p.statement.answer,
            sparq_engine::ask(graph, &r.query).unwrap(),
            "{}",
            r.query
        );
    }
}
const CASES: &[&str] = &[
    B,
    C,
    D,
    r#"SELECT ?x { VALUES ?x { "x"@en ""@en "abcdefghijklmnop"@en } FILTER (?x) }"#,
    r#"SELECT ?x { VALUES ?x { "x"@en ""@en "abcdefghijklmnop"@en } FILTER (!?x) }"#,
    "SELECT (AVG(?n) AS ?c) { VALUES ?n { -0.000000000000000001 0 } }",
    "SELECT (AVG(?n) AS ?c) { VALUES ?n { 0.000000000000000001 0 } }",
    r#"SELECT ?x { VALUES ?x { "2000-02-29"^^<http://www.w3.org/2001/XMLSchema#date> } FILTER (?x < "2001-02-28"^^<http://www.w3.org/2001/XMLSchema#date>) }"#,
    "SELECT ?s { ?s :amount ?v FILTER EXISTS { ?s :account ?a MINUS { ?s :returned ?r } } }",
    "SELECT ?s { ?s :amount ?v FILTER EXISTS { { SELECT ?a WHERE { ?s :account ?a } } } }",
    "SELECT ?s { ?s :amount ?v FILTER EXISTS { { SELECT ?s WHERE { ?s :returned ?a } } } }",
    "SELECT ?n (COUNT(*) AS ?c) { VALUES ?n { 1 1.0 1.00 } } GROUP BY ?n",
    "SELECT (SUM(?n) AS ?c) { VALUES ?n { 1.00 1.00 } }",
    "SELECT (SUM(?n) AS ?c) { VALUES ?n { \"1\"^^<http://www.w3.org/2001/XMLSchema#decimal> } }",
    "SELECT (SUM(?n) AS ?c) { VALUES ?n { 1 2 } }",
    "SELECT (AVG(?n) AS ?c) { VALUES ?n { 1 2 4 } }",
    "SELECT (MIN(?n) AS ?s) (MAX(?n) AS ?c) { VALUES ?n { 1 1.0 1.00 } }",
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
    "SELECT ?v { VALUES ?v { 1 2 } MINUS { VALUES ?x { 3 4 } } }",
    "SELECT ?s { ?s :account ?a . ?x :amount ?v FILTER NOT EXISTS { ?x :returned true } }",
    "SELECT ?s { ?s :account ?a . ?x :amount ?v FILTER EXISTS { ?s :returned true } }",
    "SELECT ?x { VALUES ?x { 1 2 3 } FILTER(?x NOT IN (2,3)) }",
    "SELECT ?x { VALUES ?x { 1 2 3 } FILTER(?x IN (1,3)) }",
    "SELECT ?x { VALUES ?x { 1 2 } FILTER(!(?x = \"1\")) }",
    "SELECT ?x { VALUES ?x { 1 2 } OPTIONAL { VALUES ?z { 3 } FILTER(?missing) } }",
    "SELECT ?x { VALUES ?x { 1 2 } FILTER (BOUND(?x) || ?missing) }",
    "SELECT (COUNT(DISTINCT *) AS ?n) { VALUES (?x ?y) { (1 2) (1 2) (1 UNDEF) } }",
    "SELECT (SUM(?v) AS ?s) (AVG(?v) AS ?a) { VALUES ?v { 1 \"x\" } }",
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
    "SELECT ?a ?b { VALUES (?a ?b) { (1 UNDEF) (1 2) (UNDEF 3) } MINUS { VALUES ?b { 2 } } }",
    "SELECT ?a ?b { VALUES (?a ?b) { (1 UNDEF) (1 2) } VALUES ?b { 2 3 } }",
    "SELECT ?v { { SELECT ?v { ?s :amount ?v } } UNION { VALUES ?v { 2 2 } } }",
    "SELECT ?s ?v { ?s :amount ?v } VALUES ?s { <urn:s1> <urn:s1> }",
    "SELECT ?v { ?s :amount ?v FILTER (?v >= 1250 && (?v < 1300 || !BOUND(?u))) }",
    "SELECT ?s { ?s :amount ?v FILTER (?v = 1250 && !sameTerm(?v,1250)) }",
    "SELECT ?s { ?s :amount ?v FILTER (?v != 1250) }",
    "SELECT ?s { ?s :amount ?v FILTER NOT EXISTS { ?x :returned true FILTER (?x = ?s) } }",
    "SELECT ?v { ?s :amount ?v . { SELECT ?v { ?s :amount ?v } } }",
    "SELECT (COUNT(*) AS ?n) (SUM(?v) AS ?s) (MIN(?v) AS ?lo) (MAX(?v) AS ?hi) { ?s1 :amount ?v }",
    "SELECT (AVG(?n) AS ?avg) (COUNT(?n) AS ?count) { VALUES ?n { 1 2 UNDEF } }",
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
fn differential_algebra() {
    let doc = payments(1, 7);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let c = Imported::import(&doc).unwrap();
    for &q in CASES {
        let r = req(q, 1);
        let p = evaluate(&r, &[&c]);
        compare(&r, &graph, &p);
    }
}

#[test]
#[ignore = "complete matrices and adversarial results, run with --release"]
fn every_operator_constrained() {
    let alternate = Imported::import(&payments(2, 7)).unwrap();
    let doc = payments(1, 7);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let c = Imported::import(&doc).unwrap();
    for &q in CASES {
        let r = req(q, 1);
        let t = local(r.shape().unwrap());
        let mut p = evaluate(&r, &[&c]);
        compare(&r, &graph, &p);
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
                let width = s.variables.len() + 1;
                let at = words.len() - width * m.statement.shape.program.as_ref().unwrap().limit;
                words[at + 1] += Fr::from(50);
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
            compare(&r, &graph, &p);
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
        |m: &mut Relation| m.statement.release.labels[4] = Fr::from(7),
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
    assert!(matches!(
        Relation::prepare(&small, &small.admit(small.verification_key).unwrap(), &c),
        Err(Error::Capacity)
    ));
}

#[test]
fn admission_and_shape() {
    for (q, ok) in [
        ("ASK { ?s ?p ?o }", true),
        ("SELECT * { ?s ?p ?o }", true),
        ("ASK FROM <urn:x> { ?s ?p ?o }", false),
        ("ASK { SERVICE <urn:x> { ?s ?p ?o } }", false),
        ("SELECT * { ?s ?p ?o } ORDER BY ?p", false),
        ("SELECT * { ?s ?p ?o } LIMIT 1", false),
        ("SELECT DISTINCT ?x { ?s ?p ?x }", false),
        ("ASK { ?s ?p ?x . ?x ?a ?b . ?b ?c ?d }", false),
        ("ASK { ?s ?p ?x FILTER(RAND() > 0.5) }", false),
        ("ASK { ?s ?p ?x FILTER(?x <= 4) }", true),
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
#[ignore = "full table scans and named graphs, run with --release"]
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

#[test]
#[ignore = "actual generated keys and randomized proofs, run with --release"]
fn exchange_and_layout() {
    use service::{AcceptOnce, StoredRequest};
    struct Once(std::sync::Mutex<bool>);
    impl AcceptOnce for Once {
        fn accept_once(&self, _: Digest, _: u64, _: u64) -> Result<()> {
            if std::mem::replace(&mut *self.0.lock().unwrap(), true) {
                Err(Error::Replay)
            } else {
                Ok(())
            }
        }
    }
    let cases = [(B, vec![1, 0]), (C, vec![7, 7]), (D, vec![7, 7])];
    for (q, masks) in cases {
        let mut r = req(q, 1);
        let setup = Setup::generate_for(&r).unwrap();
        let owner = setup.verifier().unwrap();
        r.verification_key = owner.digest();
        let mut cache = HolderCache::default();
        let bytes = setup.encode();
        let key = cache.prefetch(owner.digest(), &bytes).unwrap();
        let stored = StoredRequest::create(r.clone(), &owner, [9; 32]).unwrap();
        let local = StoredRequest::read(stored.bytes(), r.issuers.clone(), &key).unwrap();
        let store = Once(Default::default());
        let mut layouts = vec![];
        for (i, mask) in masks.into_iter().enumerate() {
            let credential = payments(i as u8 + 1, mask);
            let wallet = [Imported::import(&credential).unwrap()];
            let wire = local
                .present(&key, &r.domain, &wallet, || 4, |_| Some(0))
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
                let e = key.prove(&r, &r.domain, &wallet, |_| Some(0)).unwrap();
                owner.verify(&r, &e).unwrap();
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
                    .prove(&wrong, &r.domain, &wallet, |_| panic!(
                        "shape before selection"
                    ))
                    .is_err());
                if q == B {
                    let mut alternate = r.clone();
                    alternate.query = alternate.query.replace("true", "false");
                    let positive = key
                        .prove(&alternate, &r.domain, &wallet, |_| Some(0))
                        .unwrap();
                    assert!(positive.answer);
                    assert!(owner.verify(&r, &positive).is_err());
                }
                if e.select.is_some() {
                    for change in [
                        |s: &mut Select| {
                            s.rows.remove(0);
                        },
                        |s: &mut Select| s.rows.push(s.rows[0].clone()),
                        |s: &mut Select| s.rows[0][0] = None,
                        |s: &mut Select| s.variables[0].push('x'),
                        |s: &mut Select| s.rows.reverse(),
                    ] {
                        let mut altered = e.clone();
                        change(altered.select.as_mut().unwrap());
                        assert!(owner.verify(&r, &altered).is_err());
                    }
                }
                let accepted = stored.verify(&owner, &wire, &r.domain, &store).unwrap();
                assert_eq!(accepted.select, e.select);
                assert_eq!(accepted.answer, e.answer);
                assert_eq!(
                    stored.verify(&owner, &wire, &r.domain, &store),
                    Err(Error::Replay)
                );
            }
            layouts.push((wire.len(), doc));
        }
        let [(n, x), (m, y)] = layouts.as_slice() else {
            unreachable!()
        };
        assert_eq!(n, m);
        assert_eq!(x["result"], y["result"]);
        assert_ne!(x["proof"]["proofValue"], y["proof"]["proofValue"]);
        assert_ne!(x["inputCommitment"], y["inputCommitment"]);
        for (k, v) in x.as_object().unwrap() {
            if k != "proof" && k != "inputCommitment" {
                assert_eq!(&y[k], v);
            }
        }
    }
}
