//! Compare numeric value first, then use the signed compact dictionary order.
use super::*;
use oxrdf::{vocab::xsd, Literal};

fn extrema(page: &str, distinct: &str, mask: &str, slots: u8) -> Request {
    let mut r = window("", slots);
    r.query = format!(
        "{PREFIX}SELECT (MIN({distinct} ?x) AS ?lo) (MAX({distinct} ?x) AS ?hi) {{ ?s :{page} ?x {mask} }}"
    );
    r
}

fn integer(lex: &str) -> Option<Term> {
    Some(Literal::new_typed_literal(lex, xsd::INTEGER).into())
}

#[test]
fn quantity_extrema_follow_value_then_the_whole_dictionary_key() {
    // A single subject gives both index sets the same object order.
    let digits = format!("{}1", "0".repeat(127));
    for page in ["p", "q", "amount"] {
        let a = issue_page(page, 1, &[("s", "1", "integer"), ("s", "01", "integer")]);
        let b = issue_page(page, 2, &[("s", "-0", "integer"), ("s", "0", "integer")]);
        let c = issue_page(page, 3, &[("s", "02", "integer"), ("s", "2", "integer")]);
        let d = issue_page(
            page,
            4,
            &[("s", &digits, "integer"), ("s", &digits, "decimal")],
        );
        let docs = [&a, &b, &c, &d];
        let graph = reference(&docs);
        let imported = docs.map(|doc| Imported::import(doc).unwrap());
        let mut entries = imported.iter().collect::<Vec<_>>();
        for (distinct, mask, pair) in [
            ("", "", [integer("-0"), integer("2")]),
            (
                "DISTINCT",
                "FILTER(?x = 1)",
                [
                    Some(Literal::new_typed_literal(&digits, xsd::DECIMAL).into()),
                    integer("1"),
                ],
            ),
            ("", "FILTER(?x < 0)", [None, None]),
        ] {
            let r = extrema(page, distinct, mask, 4);
            let p = evaluate(&r, &entries);
            compare(&r, &graph, &p);
            assert_eq!(
                p.statement.release.select.as_ref().unwrap().rows,
                [pair.to_vec()]
            );
            entries.rotate_left(1);
            let rotated = evaluate(&r, &entries);
            assert_eq!(rotated.statement.release.words, p.statement.release.words);
        }
    }
}

#[test]
fn quantity_extrema_charge_every_candidate_and_bind_late_words() {
    let r = extrema("p", "", "", 1);
    let report = r.explain();
    assert_eq!(report.first_failure, None);
    assert_eq!(
        report.comparison_bits,
        2 * 2 * (1 + columns::table::QUANTITY_WORDS) * 250
    );
    let t = local(r.shape().unwrap());
    let a = issue(1, &[("s", "01", "integer"), ("s", "01", "decimal")]);
    let p = evaluate(&r, &[&Imported::import(&a).unwrap()]);
    compare(&r, &reference(&[&a]), &p);
    let answer = p.statement.release.select.as_ref().unwrap();
    let decimal = Some(Literal::new_typed_literal("01", xsd::DECIMAL).into());
    assert_eq!(answer.rows, [vec![decimal, integer("01")]]);
    assert!(valid(&t, p.clone()));
    assert!(valid(&t, repack(&p, answer.clone())));
    for i in 0..2 {
        let mut alternate = answer.clone();
        alternate.rows[0][i] = answer.rows[0][1 - i].clone();
        assert!(!valid(&t, repack(&p, alternate)));
    }
    for i in 0..columns::table::QUANTITY_WORDS {
        let mut changed = p.clone();
        changed.slots[0].table.quantity_keys[6][0][i] += Fr::from(1);
        assert!(!valid(&t, changed));
    }
    let mut changed = p.clone();
    changed.slots[0].table.quantity_keys[6].swap(0, 1);
    assert!(!valid(&t, changed));
    let sparse = issue(2, &[("s", "01", "integer")]);
    let mut padded = evaluate(&r, &[&Imported::import(&sparse).unwrap()]);
    assert!(valid(&t, padded.clone()));
    padded.slots[0].table.quantity_keys[6][1][0] = Fr::from(1);
    assert!(!valid(&t, padded));
}

#[test]
fn quantity_extrema_proofs_hide_ties_and_unused_rows() {
    // Only the minimum is released. It gives no information about
    // whether another spelling ties it, or even whether a second row exists.
    let mut r = window("", 1);
    r.query = format!("{PREFIX}SELECT (MIN(?x) AS ?lo) {{ ?s :p ?x }}");
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let key = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let mut layout = None;
    for doc in [
        issue(1, &[("a", "1", "integer"), ("z", "01", "integer")]),
        issue(2, &[("a", "01", "integer"), ("z", "1", "integer")]),
        issue(3, &[("y", "01", "integer")]),
    ] {
        let wallet = [Imported::import(&doc).unwrap()];
        let mut evidence = key
            .prove(&r, &r.domain, &wallet, |_| Some(0), |_, _| true)
            .unwrap();
        owner.verify(&r, &evidence).unwrap();
        assert_eq!(
            evidence.select.as_ref().unwrap().rows,
            [vec![integer("01")]]
        );
        let mut changed = evidence.clone();
        changed.select.as_mut().unwrap().rows[0][0] = integer("1");
        assert!(owner.verify(&r, &changed).is_err());
        for offset in [0, 32, 96] {
            let mut changed = evidence.clone();
            changed.proof[offset] ^= 1;
            assert!(owner.verify(&r, &changed).is_err());
        }
        let mut changed = evidence.clone();
        changed.commitment[0] ^= 1;
        assert!(owner.verify(&r, &changed).is_err());
        for (from, to) in [(":p ", ":q "), ("MIN", "MAX"), ("?x", "?v")] {
            let mut changed = r.clone();
            changed.query = r.query.replace(from, to);
            assert!(owner.verify(&changed, &evidence).is_err());
        }
        evidence.proof.fill(0);
        evidence.commitment.fill(0);
        let view = crate::service::presentation(&r, &evidence);
        assert_eq!(layout.get_or_insert_with(|| view.clone()), &view);
    }
}

#[test]
fn construct_cut_distinguishes_subjects_with_the_same_object() {
    let mut r = window("", 1);
    r.query = format!(
        "{PREFIX}CONSTRUCT {{ ?s :amount ?x }} WHERE {{ ?s :amount ?x }} ORDER BY DESC(?x) LIMIT 1"
    );
    let t = local(r.shape().unwrap());
    let stem = "a".repeat(251);
    let (a, b) = (format!("{stem}1"), format!("{stem}2"));
    for (first, last) in [(&b, &a), (&a, &b)] {
        let doc = issue_page(
            "amount",
            1,
            &[(first, "01", "integer"), (last, "01", "integer")],
        );
        let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
        compare(&r, &reference(&[&doc]), &p);
        assert!(valid(&t, p.clone()));
        let triple = |s: &str| {
            Construct::from_nquads(&format!(
            "<urn:{s}> <urn:payments:amount> \"01\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n"
        ))
            .unwrap()
        };
        assert_eq!(p.statement.release.graph, Some(triple(&a)));
        let program = p.statement.shape.program.as_ref().unwrap();
        for (s, correct) in [(&a, true), (&b, false)] {
            let mut other = p.clone();
            let mut release = program.checked(None, Some(triple(s))).unwrap();
            release.positions.clone_from(&p.statement.release.positions);
            release.labels.clone_from(&p.statement.release.labels);
            other.statement.release = release;
            assert_eq!(valid(&t, other), correct);
        }
        let mut swapped = p.clone();
        swapped.slots[0].table.subject_keys[2].swap(0, 1);
        assert!(!valid(&t, swapped));
    }
}
