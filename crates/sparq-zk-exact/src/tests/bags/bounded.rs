use super::*;

#[test]
fn overflow_precedes_consent_and_only_the_holder_learns_why() {
    let mut r = req(C, 1);
    r.max_results = 2;
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    let stored = service::StoredRequest::create(r, &owner, [9; 32]).unwrap();
    let r = stored.request();
    let key = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let wallet = [Imported::import(&payments(1, 7)).unwrap()];
    let consent = |_: &Request, _: &Evidence| panic!("consent after overflow");
    assert!(matches!(
        key.prove(r, &r.domain, &wallet, |_| Some(0), consent),
        Err(Error::TooManyRows)
    ));

    let clock = Clock::new(4);
    let slot = service::ReleaseSlot {
        consent: &consent,
        ..clock.slot()
    };
    assert_eq!(
        stored.present(&key, &r.domain, &wallet, slot, |_| Some(0)),
        Err(Error::Refused)
    );
    assert_eq!(clock.0.get(), 5);
    let mut different = r.clone();
    different.max_results = 3;
    assert!(different.admit_for(&owner).is_err());
}

#[test]
fn the_public_prefix_binds_the_entire_bag() {
    let mut r = req(C, 1);
    r.max_results = 2;
    let shape = r.shape().unwrap();
    let t = local(shape.clone());
    let wallet = [1, 5, 7].map(|mask| Imported::import(&payments(1, mask)).unwrap());
    let one = evaluate(&r, &[&wallet[0]]);
    let two = evaluate(&r, &[&wallet[1]]);
    assert!(valid(&t, one.clone()));
    assert!(valid(&t, two.clone()));

    let mut repeated = two.statement.release.select.clone().unwrap();
    assert_ne!(repeated.rows[0], repeated.rows[1]);
    repeated.rows[1] = repeated.rows[0].clone();
    assert!(!valid(&t, repack(&two, repeated)));
    let mut missing = two.statement.release.select.clone().unwrap();
    missing.rows.pop();
    assert!(!valid(&t, repack(&two, missing)));

    // Move a live row (header and identity) behind padding. Its value and
    // the public count are unchanged.
    let mut hole = one.clone();
    let words = &mut hole.statement.release.words;
    let start = words.len() - 4;
    words[start..].rotate_left(2);
    assert!(!valid(&t, hole));
    let mut count = one;
    let words = &mut count.statement.release.words;
    let count_index = words.len() - 5;
    words[count_index] += Fr::from(1);
    assert!(!valid(&t, count));

    // Bypass local evaluation with the real three-row witness and a
    // two-row statement. Even a truthful count cannot rescue a truncation.
    let mut larger = r.clone();
    larger.max_results = 3;
    let mut overflow = evaluate(&larger, &[&wallet[2]]);
    overflow.statement.shape = shape;
    overflow.statement.release = two.statement.release;
    assert!(!valid(&t, overflow.clone()));
    let words = &mut overflow.statement.release.words;
    let count_index = words.len() - 5;
    words[count_index] = Fr::from(3);
    assert!(!valid(&t, overflow));
}

#[test]
fn grouped_iri_extrema_ignore_later_words_after_a_deciding_difference() {
    let doc = payments(1, 7);
    let wallet = Imported::import(&doc).unwrap();
    let graph = windows::reference(&[&doc]);
    for op in ["MIN", "MAX"] {
        let r = req(
            &format!("SELECT ?s ({op}(?s) AS ?out) {{ ?s :category ?c }} GROUP BY ?s"),
            1,
        );
        let p = evaluate(&r, &[&wallet]);
        compare(&r, &graph, &p);
        assert!(valid(&local(r.shape().unwrap()), p));
    }
}
