use sparq_difftest::answer::{Answer, Compared, Table};
use sparq_difftest::multiset::rdf_multiset_equal;
use sparq_difftest::{
    canonical_graph, canonical_key, solutions_isomorphic, term_equal_rdf, IsoError, Solution, Term,
};

fn iri(id: &str) -> Term {
    Term::Iri(format!("urn:{id}"))
}

fn blank(id: &str) -> Term {
    Term::Blank(id.into())
}

fn table(rows: Vec<Solution>) -> Table {
    Table {
        vars: vec!["k".into(), "v".into()],
        rows,
    }
}

fn row(k: Term, v: Term) -> Solution {
    Solution::from([("k".into(), k), ("v".into(), v)])
}

#[test]
fn diagnostics_identify_the_answer_and_unmatched_values() {
    let err = Answer::Boolean(false)
        .compare(&Answer::Boolean(true), &[], false)
        .unwrap_err();
    assert!(err.contains("ASK") && err.contains("false") && err.contains("true"));

    let common = row(iri("common"), iri("value"));
    let a = table(vec![common.clone(), row(iri("left"), iri("value"))]);
    let b = table(vec![common, row(iri("right"), iri("value"))]);
    let err = a.compare(&b, &[], false).unwrap_err();
    assert!(err.contains("urn:left") && err.contains("urn:right"));
    assert!(!err.contains("urn:common"));
    let err = a.compare(&b, &["k".into()], false).unwrap_err();
    assert!(err.contains("row 1") && err.contains("urn:left") && err.contains("urn:right"));
}

#[test]
fn blank_labels_are_local_but_earlier_sort_keys_still_matter() {
    let a = table(vec![row(iri("a"), blank("1")), row(iri("b"), blank("2"))]);
    let b = table(vec![row(iri("b"), blank("x")), row(iri("a"), blank("y"))]);
    assert_eq!(a.compare(&b, &[], false), Ok(Compared::Isomorphic));
    assert_eq!(
        a.compare(&b, &["v".into(), "k".into()], false),
        Ok(Compared::Isomorphic)
    );
    assert!(a
        .compare(&b, &["k".into(), "v".into(), "k".into()], false)
        .is_err());
    let ground = table(vec![row(iri("a"), iri("1")), row(iri("b"), iri("2"))]);
    assert!(ground
        .compare(&a, &[], false)
        .unwrap_err()
        .contains("isomorphic"));
    assert!(a.compare(&ground, &[], false).is_err());
}

#[test]
fn triple_positions_and_triage_are_distinct() {
    let t = Term::Triple(Box::new([iri("s"), iri("p"), blank("x")]));
    for changed in [
        [iri("other"), iri("p"), blank("x")],
        [iri("s"), iri("other"), blank("x")],
        [iri("s"), iri("p"), blank("other")],
    ] {
        assert!(!term_equal_rdf(&t, &Term::Triple(Box::new(changed))));
    }
    assert_eq!(
        canonical_graph(&[[iri("s"), t.clone(), iri("o")]]),
        Err(IsoError::TripleTerm)
    );
    let a = table(vec![row(iri("a"), t)]);
    assert!(
        matches!(a.compare(&a, &[], false), Ok(Compared::TriageIso(msg)) if msg.contains("triple"))
    );
}

#[test]
fn language_and_lexical_identity_survive_relabelling_and_duplicates() {
    let word = |s: &str, tag: &str| Term::Literal {
        lexical: s.into(),
        datatype: String::new(),
        lang: Some(tag.into()),
    };
    let a = word("chat", "fr");
    for (b, equal) in [
        (word("chat", "FR"), true),
        (word("chat", "en"), false),
        (word("Chat", "fr"), false),
    ] {
        assert_eq!(term_equal_rdf(&a, &b), equal);
        assert_eq!(canonical_key(&a) == canonical_key(&b), equal);
        let left = row(blank("x"), a.clone());
        let right = row(blank("y"), b.clone());
        assert_eq!(
            solutions_isomorphic(&[left.clone(), left], &[right.clone(), right]).unwrap(),
            equal
        );
        assert_eq!(
            rdf_multiset_equal(&[row(blank("x"), a.clone())], &[row(blank("x"), b)]),
            equal
        );
    }
}
