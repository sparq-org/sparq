//! A consumer determines whether a cut can expose the chosen occurrence.
use super::*;

pub(super) fn refuse(r: &Request, reason: &str) {
    let plan = r.explain();
    assert_eq!(plan.first_failure.as_deref(), Some(reason), "{}", r.query);
    assert_eq!(plan.setup_bytes, 0);
    assert!(matches!(
        r.admit(r.verification_key),
        Err(Error::UnsupportedQuery)
    ));
    assert!(matches!(r.shape(), Err(Error::UnsupportedQuery)));
}

pub(super) fn require_ground(r: &mut Request) {
    let list = [Condition::NoBlankKey];
    assert_eq!(
        r.admit(r.verification_key).err(),
        Some(Error::NeededConditions(ConditionSet::new(&list))),
        "{}",
        r.query
    );
    r.checks.conditions = list.to_vec();
    assert_eq!(r.admit(r.verification_key).unwrap().conditions(), list);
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
        for mut r in [hidden.clone(), ask("IF(true, ?b, ?k)")] {
            require_ground(&mut r);
            conditions::outside(&r, &[&doc], Condition::NoBlankKey);
        }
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
            for key in ["(1)", "DESC(1+2)", "?absent", "STR('a')", "(1) (2)"] {
                r.query = format!("{PREFIX}SELECT ?x {{ {body} }} ORDER BY {key} {suffix}");
                refuse(&r, "private slice ORDER BY key variation not established");
            }
            r.query = format!("{PREFIX}SELECT ?x {{ {body} }} ORDER BY ?x {suffix}");
            assert_eq!(r.explain().first_failure, None, "{}", r.query);
        }
    }
    for query in [
        "SELECT ?x { ?s :p ?x BIND(1 AS ?key) } ORDER BY ?key LIMIT 1",
        "SELECT ?x { ?s :p ?x BIND(1 AS ?k) BIND(?k AS ?key) } ORDER BY ?key LIMIT 1",
        "SELECT ?x { VALUES (?x ?key) { (1 2) (2 2) } FILTER EXISTS { ?s :p ?x } } ORDER BY ?key LIMIT 1",
    ] {
        let mut r = window("", 2);
        r.query = format!("{PREFIX}{query}");
        refuse(&r, "private slice ORDER BY key variation not established");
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

#[test]
fn public_sort_cannot_hide_the_order_of_unequal_blank_multiplicities() {
    let doc=columns::issue_for(columns::WIDE_SCHEMA,
        &(licence(1,&[],false).document+
        "<urn:a> <urn:payments:account> _:x .\n<urn:b> <urn:payments:account> _:y .\n<urn:c> <urn:payments:account> _:x .\n"),
        &issuer(1).method,&keypair_from_seed(&[1;32]),[7;32],Default::default()).unwrap();
    let graph = reference(&[&doc]);
    let mut patterns = vec![];
    for dir in ["ASC", "DESC"] {
        for (target, body, key) in [
            ("?b", "?s :account ?b", "?b"),
            ("(?b AS ?v)", "?s :account ?b", "?v"),
            ("?v", "?s :account ?b BIND(?b AS ?v)", "?v"),
        ] {
            let mut r = req(
                &format!("SELECT {target} {{ {body} }} ORDER BY {dir}({key})"),
                1,
            );
            for issuer in &mut r.issuers {
                issuer.schema = columns::WIDE_SCHEMA;
            }
            let plain = sparq_engine::query(&graph, &r.query).unwrap();
            assert_eq!(plain.rows.len(), 3);
            assert_ne!(plain.rows[0], plain.rows[2]);
            let same_first = plain.rows[0] == plain.rows[1];
            if target == "?b" {
                patterns.push(same_first);
            }
            assert_eq!(same_first, *patterns.last().unwrap());
            require_ground(&mut r);
            let plan = r.admit(r.verification_key).unwrap();
            assert_eq!(
                Relation::prepare(&r, &plan, &Imported::import(&doc).unwrap()).err(),
                Some(Error::OutsideConditions(Condition::NoBlankKey))
            );
            r.query.push_str(" LIMIT 8");
            r.checks.conditions.clear();
            refuse(&r, "order key may distinguish blank nodes");
        }
    }
    assert_ne!(patterns[0], patterns[1]);
}

#[test]
fn a_private_boolean_mask_cannot_choose_an_extremum_spelling() {
    for function in ["MIN", "MAX"] {
        for mask in [
            "FILTER EXISTS { ?s :p ?x }",
            "FILTER NOT EXISTS { ?s :p ?x }",
        ] {
            let r = req(
                &format!(
                    "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
                 SELECT ({function}(?x) AS ?v) {{ VALUES ?x {{false '0'^^xsd:boolean}} {mask} }}"
                ),
                1,
            );
            let plan = r.explain();
            assert!(plan.first_failure.is_some());
            assert_eq!(plan.setup_bytes, 0);
            assert!(r.admit(r.verification_key).is_err());
        }
    }
}

#[test]
fn four_slot_count_and_existence_use_only_page_cardinality() {
    let issue = |n| {
        let mut doc = licence(1, &[], false).document;
        for i in 0..n {
            doc += &format!("<urn:s{i}> <urn:payments:category> <urn:v{i}> .\n");
        }
        columns::issue_for(
            columns::NUMERIC_SCHEMA,
            &doc,
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [1; 32],
            Default::default(),
        )
        .unwrap()
    };
    for start in [0, 1] {
        let inner = format!("{{ SELECT ?s ?v {{ ?s :category ?v }} OFFSET {start} LIMIT 2 }}");
        let mut r = window("", 4);
        r.query = format!("{PREFIX}SELECT (COUNT(*) AS ?n) {{ {inner} }}");
        let plan = r.explain();
        assert_eq!(plan.first_failure, None);
        assert_eq!(plan.comparison_bits, 2 * 15);
        assert!(plan.setup_bytes > 0);
        let t = local(r.shape().unwrap());
        for n in [0, 1, 2, 3] {
            let doc = issue(n);
            let graph = reference(&[&doc]);
            let imported = Imported::import(&doc).unwrap();
            let p = evaluate(&r, &[&imported]);
            compare(&r, &graph, &p);
            let count = (n - start).clamp(0, 2);
            let mut select = p.statement.release.select.clone().unwrap();
            assert_eq!(
                select.rows,
                [vec![Some(oxrdf::Literal::from(count).into())]]
            );
            if n == 2 {
                assert!(valid(&t, p.clone()));
                select.rows[0][0] = Some(oxrdf::Literal::from(count + 1).into());
                assert!(!valid(&t, repack(&p, select)));
            }
            for body in [inner.clone(), format!("FILTER EXISTS {{ {inner} }}")] {
                let mut ask = r.clone();
                ask.query = format!("{PREFIX}ASK {{ {body} }}");
                let answer = evaluate(&ask, &[&imported]);
                assert_eq!(answer.statement.answer, count != 0);
                compare(&ask, &graph, &answer);
            }
        }
        r.query = format!("{PREFIX}SELECT (COUNT(*) AS ?n) {{ {inner} FILTER(?s=<urn:s0>) }}");
        let filter = r.explain();
        assert!(filter.first_failure.is_some());
        assert_eq!(filter.setup_bytes, 0);
        assert_eq!(
            filter.first_failure.as_deref(),
            Some("slice input order is not determined")
        );
        assert_eq!(filter.comparison_bits, 0);
    }
}
