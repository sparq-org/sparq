//! A consumer determines whether a cut can expose the chosen occurrence.
use super::*;

fn refuse(r: &Request, reason: &str) {
    let plan = r.explain();
    assert_eq!(plan.first_failure.as_deref(), Some(reason), "{}", r.query);
    assert_eq!(plan.setup_bytes, 0);
    assert!(matches!(
        r.admit(r.verification_key),
        Err(Error::UnsupportedQuery)
    ));
    assert!(matches!(r.shape(), Err(Error::UnsupportedQuery)));
}

#[test]
fn hidden_blank_order_does_not_choose_an_ask_witness() {
    let doc = columns::issue(
        &(licence(1, &[], false).document
            + "<urn:a> <urn:payments:account> _:x .\n<urn:b> <urn:payments:account> _:y .\n"),
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [7; 32],
    )
    .unwrap();
    let graph = reference(&[&doc]);
    let wallet = [Imported::import(&doc).unwrap()];
    for (dir, truth) in [("ASC", false), ("DESC", true)] {
        let ask = |key: &str| {
            req(
                &format!(
            "ASK {{ {{ SELECT ?k {{ ?s :account ?b BIND(IF(sameTerm(?s,<urn:a>),'a','b') AS ?k) }}
              ORDER BY {dir}({key}) ?k LIMIT 1 }} FILTER(?k='a') }}"
        ),
                1,
            )
        };
        let hidden = ask("?b");
        assert_eq!(sparq_engine::ask(&graph, &hidden.query).unwrap(), truth);
        refuse(&hidden, "order key may distinguish blank nodes");
        refuse(
            &ask("IF(true, ?b, ?k)"),
            "order key may distinguish blank nodes",
        );
        let mut r = ask("?k");
        let p = evaluate(&r, &[&wallet[0]]);
        compare(&r, &graph, &p);
        assert_eq!(p.statement.answer, !truth);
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
        assert_eq!(proof.answer, !truth);
        let mut changed = r.clone();
        changed.query = hidden.query;
        assert!(owner.verify(&changed, &proof).is_err());
        proof.answer = truth;
        assert!(owner.verify(&r, &proof).is_err());
    }
}

#[test]
fn only_plain_cardinality_survives_a_private_unordered_cut() {
    let inner = "{ SELECT ?s { ?s :amount ?v } LIMIT 1 }";
    let r = req(
        &format!("SELECT (COUNT(*) AS ?n) {{ {{ SELECT ?s {{ {inner} }} }} }}"),
        1,
    );
    let t = local(r.shape().unwrap());
    let mut statement = None;
    for n in [0, 1, 3, 7] {
        let doc = payments(1, n);
        let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
        compare(&r, &reference(&[&doc]), &p);
        let mut value = p.statement.release.select.clone().unwrap();
        let expected = i64::from(n != 0);
        assert_eq!(
            value.rows,
            [vec![Some(oxrdf::Literal::from(expected).into())]]
        );
        if n != 0 {
            assert_eq!(
                statement.get_or_insert_with(|| p.statement.release.words.clone()),
                &p.statement.release.words
            );
        }
        assert!(valid(&t, p.clone()));
        value.rows[0][0] = Some(oxrdf::Literal::from(1 - expected).into());
        assert!(!valid(&t, repack(&p, value)));
    }
    for q in [
        format!("SELECT (COUNT(?s) AS ?n) {{ {inner} }}"),
        format!("SELECT (COUNT(DISTINCT *) AS ?n) {{ {inner} }}"),
        format!("SELECT (COUNT(*) AS ?n) {{ {inner} }} GROUP BY ?s"),
        format!("SELECT (COUNT(*) AS ?n) {{ {inner} FILTER(?s=<urn:s0>) }}"),
        format!("SELECT (COUNT(*) AS ?n) {{ {inner} VALUES ?s {{ <urn:s0> }} }}"),
        format!("SELECT (COUNT(*) AS ?n) {{ {{SELECT DISTINCT ?s {{ {inner} }} }} }}"),
        format!("SELECT ?s (COUNT(*) AS ?n) {{ {inner} }} GROUP BY ?s"),
        format!("ASK {{ {inner} FILTER(?s=<urn:s0>) }}"),
    ] {
        refuse(&req(&q, 1), "slice input order is not determined");
    }
}

#[test]
fn inline_window_charges_ranks_without_identity_comparisons() {
    let pairs = (0..64)
        .map(|i| format!("({i} {})", 63 - i))
        .collect::<String>();
    let r = req(
        &format!("SELECT ?x ?y {{ VALUES (?x ?y) {{ {pairs} }} }} LIMIT 2"),
        1,
    );
    let plan = r.explain();
    assert_eq!(plan.first_failure, None);
    assert_eq!(plan.comparison_bits, 0);
    assert!(plan.work >= 64 * 64);
    assert!(plan.setup_bytes > 0);
    let doc = payments(1, 0);
    let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
    compare(&r, &reference(&[&doc]), &p);
    let t = local(r.shape().unwrap());
    assert!(valid(&t, p.clone()));
    let mut wrong = p.statement.release.select.clone().unwrap();
    wrong.rows[1][1] = Some(oxrdf::Literal::from(63).into());
    assert!(!valid(&t, repack(&p, wrong)));
}

#[test]
fn private_masks_and_scans_cannot_act_as_public_input_order() {
    for suffix in ["LIMIT 1", "OFFSET 1", "OFFSET 1 LIMIT 1"] {
        for body in [
            "?s :p ?x",
            "VALUES ?x {1 2} FILTER EXISTS { ?s :p ?x }",
            "VALUES ?x {1 2} FILTER NOT EXISTS { ?s :p ?x }",
        ] {
            let mut r = window("", 2);
            r.query = format!("{PREFIX}SELECT ?x {{ {body} }} {suffix}");
            refuse(&r, "unordered slice may distinguish private members");
            r.query = format!("{PREFIX}SELECT ?x {{ {body} }} ORDER BY ?x {suffix}");
            assert_eq!(r.explain().first_failure, None, "{}", r.query);
        }
    }
    for query in [
        "CONSTRUCT { <urn:out> :copy ?x } WHERE { ?s :p ?x } LIMIT 1",
        "ASK { {SELECT ?x { ?s :p ?x } LIMIT 1} FILTER(?x = 1) }",
        "SELECT ?x { {SELECT ?x { ?s :p ?x } LIMIT 1} } ORDER BY ?x",
        "ASK { FILTER EXISTS { {SELECT ?x { ?s :p ?x } LIMIT 1} FILTER(?x = 1) } }",
    ] {
        let mut r = window("", 2);
        r.query = format!("{PREFIX}{query}");
        refuse(&r, "unordered slice may distinguish private members");
    }
}
