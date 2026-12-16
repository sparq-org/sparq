use super::*;

const XSD: &str = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

fn check(q: &str, doc: &Credential) -> (Request, Relation) {
    let mut r = window("", 1);
    r.query = format!("{PREFIX}{XSD}{q}");
    let p = evaluate(&r, &[&Imported::import(doc).unwrap()]);
    compare(&r, &reference(&[doc]), &p);
    assert!(valid(&local(r.shape().unwrap()), p.clone()), "{q}");
    (r, p)
}

fn disagree(r: &Request, p: &Relation, col: usize, value: Option<i64>) {
    let mut changed = p.statement.release.select.clone().unwrap();
    let alternate = value.map(|v| oxrdf::Literal::from(v).into());
    assert_ne!(changed.rows[0][col], alternate);
    changed.rows[0][col] = alternate;
    assert!(
        !valid(&local(r.shape().unwrap()), repack(p, changed)),
        "{}",
        r.query
    );
}

#[test]
fn errors_precede_distinct_and_only_poison_active_members() {
    let zero = ("a", "0", "integer");
    let one = ("b", "1", "integer");
    let expr = "IF(xsd:boolean(?v), 1, 1 / 0)";
    for facts in [vec![], vec![zero], vec![one], vec![zero, one]] {
        let doc = issue(1, &facts);
        let error = facts.contains(&zero);
        let (r, p) = check(
            &format!("SELECT (SUM({expr}) AS ?n) (AVG(DISTINCT {expr}) AS ?m) {{ ?s :p ?v }}"),
            &doc,
        );
        let answer = &p.statement.release.select.as_ref().unwrap().rows;
        assert_eq!(answer.len(), 1);
        for (i, cell) in answer[0].iter().enumerate() {
            assert_eq!(cell.is_none(), error);
            disagree(&r, &p, i, error.then_some(i64::from(facts.contains(&one))));
        }
        let (_, h) = check(
            &format!("SELECT (COUNT(*) AS ?n) {{ ?s :p ?v }} HAVING (SUM({expr}) > 0)"),
            &doc,
        );
        assert_eq!(h.statement.answer, facts == [one]);
    }
    let doc = issue(2, &[zero, one]);
    for (operand, bound) in [
        ("IF(xsd:boolean(?v), ?missing, 1 / 0)", false),
        ("IF(xsd:boolean(?v), 1, ?missing)", true),
        ("COALESCE(1 / 0, ?missing)", true),
        ("IF(1 / 0, 1, 2)", false),
        ("COALESCE(IF(xsd:boolean(?v), 1, 1 / 0), 2)", true),
    ] {
        let (r, p) = check(
            &format!(
                "SELECT (SUM(DISTINCT {operand}) AS ?n) (AVG({operand}) AS ?a) {{ ?s :p ?v }}"
            ),
            &doc,
        );
        assert!(p.statement.release.select.as_ref().unwrap().rows[0]
            .iter()
            .all(|c| c.is_some() == bound));
        disagree(&r, &p, 0, (!bound).then_some(0));
    }
    let (_, filtered) = check(
        &format!("SELECT (SUM({expr}) AS ?n) {{ ?s :p ?v FILTER(?v != 0) }}"),
        &doc,
    );
    assert_eq!(
        filtered.statement.release.select.unwrap().rows[0][0],
        Some(oxrdf::Literal::from(1).into())
    );
}

#[test]
fn solution_identity_omits_only_pattern_witnesses() {
    let doc = issue(1, &[("a", "1", "integer"), ("b", "1", "integer")]);
    for (subject, distinct) in [("_:s", 1), ("[]", 1), ("?s", 2)] {
        let body = format!("{subject} :p ?v FILTER(xsd:boolean(?v))");
        for grouping in ["", "GROUP BY ?v"] {
            let (r, p) = check(
                &format!(
                    "SELECT (COUNT(*) AS ?n) (COUNT(DISTINCT *) AS ?d) {{ {body} }} {grouping}"
                ),
                &doc,
            );
            assert_eq!(
                p.statement.release.select.as_ref().unwrap().rows,
                [vec![
                    Some(oxrdf::Literal::from(2).into()),
                    Some(oxrdf::Literal::from(distinct).into())
                ]]
            );
            disagree(&r, &p, 1, Some(3 - distinct));
            let (_,having)=check(&format!("SELECT (COUNT(*) AS ?n) {{ {body} }} {grouping} HAVING (COUNT(DISTINCT *) > 1)"),&doc);
            assert_eq!(having.statement.answer, distinct == 2);
        }
    }
    let (r, p) = check(
        "SELECT (COUNT(*) AS ?n) (COUNT(DISTINCT *) AS ?d) { _:s :p 1 }",
        &doc,
    );
    disagree(&r, &p, 1, Some(2));
}

#[test]
fn verified_aggregates_bind_errors_and_visible_counts() {
    let mut r = window("", 1);
    let e = "IF(xsd:boolean(?v), 1, 1 / 0)";
    r.query = format!("{PREFIX}{XSD}SELECT (COUNT(*) AS ?n) (COUNT(DISTINCT *) AS ?d) (SUM({e}) AS ?sum) (AVG({e}) AS ?avg) {{ _:s :p ?v }}");
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let approved = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let mut size = None;
    let zero = ("a", "0", "integer");
    let one = ("b", "1", "integer");
    for facts in [
        vec![],
        vec![zero],
        vec![one],
        vec![zero, one],
        vec![("a", "1", "integer"), one],
    ] {
        let doc = issue(1, &facts);
        let expected = sparq_engine::query(&reference(&[&doc]), &r.query).unwrap();
        let proof = approved
            .prove(
                &r,
                &r.domain,
                &[Imported::import(&doc).unwrap()],
                |_| Some(0),
                |_, _| true,
            )
            .unwrap();
        owner.verify(&r, &proof).unwrap();
        assert_eq!(proof.select.as_ref().unwrap().rows, expected.rows);
        assert_eq!(*size.get_or_insert(proof.proof.len()), proof.proof.len());
        for i in 0..4 {
            let mut other = proof.clone();
            let cell = &mut other.select.as_mut().unwrap().rows[0][i];
            *cell = cell.is_none().then(|| oxrdf::Literal::from(1).into());
            assert!(owner.verify(&r, &other).is_err());
        }
        let mut altered = proof;
        altered.proof[0] ^= 1;
        assert!(owner.verify(&r, &altered).is_err());
    }
}
