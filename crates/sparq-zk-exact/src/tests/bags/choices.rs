//! A choice consumed by a later operator can change the result cardinality.
use super::*;

fn prove_choice(q: &str, expected: usize) {
    let doc = payments(1, 7);
    let wallet = [Imported::import(&doc).unwrap()];
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let mut r = req(q, 1);
    let p = evaluate(&r, &[&wallet[0]]);
    compare(&r, &graph, &p);
    let select = p.statement.release.select.as_ref().unwrap();
    assert_eq!(select.rows.len(), expected, "{q}");
    let t = local(r.shape().unwrap());
    assert!(valid(&t, p.clone()));
    let mut wrong = select.clone();
    if expected == 0 {
        wrong.rows.push(vec![Some(oxrdf::Literal::from(1).into())]);
    } else {
        wrong.rows.clear();
    }
    assert!(!valid(&t, repack(&p, wrong.clone())));
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let key = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let mut proof = key
        .prove(&r, &r.domain, &wallet, |_| Some(0), |_, _| true)
        .unwrap();
    owner.verify(&r, &proof).unwrap();
    assert_eq!(proof.select.as_ref(), Some(select));
    let mut changed = r.clone();
    changed.query.push_str(" # same algebra");
    assert!(owner.verify(&changed, &proof).is_err());
    proof.answer = expected == 0;
    proof.select = Some(wrong);
    assert!(owner.verify(&r, &proof).is_err());
}

#[test]
fn public_choices_bind_the_join_and_the_cut_before_outer_filters() {
    for (expr, value) in [("SAMPLE(?x)", "b"), ("GROUP_CONCAT(?x)", "b a")] {
        prove_choice(&format!(
            "SELECT ?s {{ {{ SELECT ({expr} AS ?s) {{ VALUES ?x {{ 'b' 'a' }} }} }} VALUES ?s {{ '{value}' }} }}"
        ), 1);
    }
    for (values, count) in [("false '0'^^xsd:boolean", 1), ("'0'^^xsd:boolean false", 0)] {
        prove_choice(
            &format!(
                "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
            SELECT (1 AS ?x) {{ {{ SELECT ?s {{ VALUES ?s {{ {values} }} FILTER EXISTS {{}} }}
            ORDER BY ?s LIMIT 1 }} FILTER(sameTerm(?s, false)) }}"
            ),
            count,
        );
    }
    prove_choice(
        "SELECT ?s { { SELECT ?s { VALUES ?s { 'b' 'a' } } LIMIT 1 } VALUES ?s { 'b' } }",
        1,
    );
}

#[test]
fn boolean_extrema_keep_first_minimum_and_last_maximum() {
    let doc = payments(1, 7);
    let wallet = Imported::import(&doc).unwrap();
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let prefix = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>";
    for name in ["MIN", "MAX"] {
        for (values, first) in [
            ("false '0'^^xsd:boolean", true),
            ("'0'^^xsd:boolean false", false),
        ] {
            let expected = usize::from(first == (name == "MIN"));
            for filter in [
                "",
                "FILTER EXISTS {}",
                "FILTER(true || EXISTS { ?a <urn:p> ?s })",
            ] {
                let inner = format!("SELECT (1 AS ?x) {{ VALUES ?s {{ {values} }} {filter} }} HAVING (sameTerm({name}(?s), false))");
                for q in [
                    format!("{prefix} {inner}"),
                    format!("{prefix} ASK {{ {{ {inner} }} }}"),
                    format!(
                        "{prefix} CONSTRUCT {{ <urn:s> <urn:p> ?x }} WHERE {{ {{ {inner} }} }}"
                    ),
                ] {
                    let r = req(&q, 1);
                    if filter.contains("?a") {
                        // Even a lazy branch can contain a row-dependent mask.
                        let plan = r.explain();
                        assert_eq!(plan.setup_bytes, 0);
                        assert!(plan.first_failure.is_some());
                        assert!(r.admit(r.verification_key).is_err());
                        continue;
                    }
                    let p = evaluate(&r, &[&wallet]);
                    compare(&r, &graph, &p);
                    assert_eq!(p.statement.answer, expected == 1, "{q}");
                }
                if filter == "FILTER EXISTS {}" {
                    prove_choice(&format!("{prefix} {inner}"), expected);
                }
            }
        }
    }
}

#[test]
fn an_overwritten_order_key_cannot_resolve_a_cut() {
    // The inner amount can tie on different subjects. The rebinding
    // does not turn the old amount rank into a subject rank.
    let q = "SELECT ?k { { SELECT ?s { ?s :amount ?k } ORDER BY ?k } BIND(?s AS ?k) } LIMIT 1";
    let refused = req(q, 1).explain();
    assert_eq!(
        refused.first_failure.as_deref(),
        Some("slice input order is not determined")
    );
    assert_eq!(refused.setup_bytes, 0);
    let ordered = req(&q.replace("} LIMIT", "} ORDER BY ?k LIMIT"), 1);
    assert_eq!(ordered.explain().first_failure, None);
    let doc = payments(1, 7);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let p = evaluate(&ordered, &[&Imported::import(&doc).unwrap()]);
    compare(&ordered, &graph, &p);
    assert!(valid(&local(ordered.shape().unwrap()), p));
}
