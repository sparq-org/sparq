//! The public input list: its fixed order, its length and the folded layout.
use super::*;
use crate::{
    admission::Shape,
    statement::{Statement, MAX_INPUTS},
};

const WIDE: &str = "SELECT ?s ?g ?v { ?s :category ?g . ?s :amount ?v }";

fn age(change: impl FnOnce(&mut Request)) -> Request {
    let mut r = crate::tests::request([1; 32]);
    change(&mut r);
    r
}

#[test]
fn length_depends_only_on_the_public_shape() {
    let snapshot = checks::snapshot();
    for r in [
        age(|_| ()),
        age(|r| r.max_credentials = 4),
        checks::policy(&snapshot),
        age(|_| ())
            .subject_age("2009-05-23", 1, vec![snapshot.digest()])
            .unwrap(),
        req(C, 1),
        req(C, 4),
        req(WIDE, 1),
    ] {
        let shape = r.shape().unwrap();
        let len = local(shape.clone()).inputs - 1;
        let blank = Statement::blank(shape);
        assert_eq!(blank.public().len(), len);
        // Neither the answer nor a changed policy value moves a word.
        let mut other = blank.clone();
        other.answer = !other.answer;
        other.minimum += 1;
        other.times[0] += Fr::from(1);
        other.keys[0][7] += Fr::from(1);
        other.commitment.x += Fr::from(1);
        assert_eq!(other.public().len(), len);
        assert_ne!(other.public(), blank.public());
    }
}

#[test]
fn the_documented_order_is_the_instance() {
    let r = req(C, 1);
    let c = Imported::import(&payments(1, 7)).unwrap();
    let s = evaluate(&r, &[&c]).statement;
    let public = s.public();
    let inputs = s.inputs();
    let mut expected = vec![s.digest()];
    expected.extend(s.times);
    expected.push(Fr::from(s.minimum));
    expected.extend(s.authorizations());
    expected.extend(&s.release.words);
    expected.push(Fr::from(s.answer));
    expected.extend([s.commitment.x, s.commitment.y]);
    assert_eq!(public, expected);
    // These words exist only for shapes that read them.
    assert!(inputs.holder.is_none() && inputs.cutoff.is_none() && inputs.issuer_only.is_none());
    assert!(inputs.allow_missing.is_none() && inputs.snapshots.is_empty());

    let snapshot = checks::snapshot();
    let s = Statement::blank(checks::policy(&snapshot).shape().unwrap());
    let inputs = s.inputs();
    assert!(inputs.holder.is_some() && inputs.cutoff.is_some() && inputs.issuer_only.is_some());
    assert!(inputs.allow_missing.is_some());
    assert_eq!(inputs.snapshots.len(), inputs.issuers.len());
}

#[test]
fn a_wide_result_keeps_a_prefix_and_folds_the_tail() {
    let r = req(WIDE, 1);
    let t = local(r.shape().unwrap());
    assert_eq!(t.inputs, 1 + MAX_INPUTS);
    let c = Imported::import(&payments(1, 7)).unwrap();
    let p = evaluate(&r, &[&c]);
    assert!(!p.statement.release.select.as_ref().unwrap().rows.is_empty());
    let s = &p.statement;
    let public = s.public();
    assert_eq!(public.len(), MAX_INPUTS);
    // The documented order, as for a narrow shape.
    let mut words = vec![s.digest()];
    words.extend(s.times);
    words.push(Fr::from(s.minimum));
    words.extend(s.authorizations());
    words.extend(&s.release.words);
    words.push(Fr::from(s.answer));
    words.extend([s.commitment.x, s.commitment.y]);
    let prefix = MAX_INPUTS - 1;
    assert!(words.len() > MAX_INPUTS);
    assert_eq!(public[..prefix], words[..prefix]);
    assert!(valid(&t, p.clone()));
    let z = p.clone().assign(t.variables).unwrap();
    assert_eq!(z[1..t.inputs], public[..]);
    // A word of the prefix is an input of its own, which the key ties to
    // the proof like any narrow input. A word of the tail moves the fold.
    type Change = fn(&mut Statement);
    let changes: [(Change, bool); 6] = [
        (|s| s.release.words[1] += Fr::from(1), false),
        (|s| s.context[0] += Fr::from(1), false),
        (|s| s.schema_digest[1] += Fr::from(1), false),
        (|s| s.keys[1][5] += Fr::from(1), false),
        (|s| s.commitment.y += Fr::from(1), true),
        (
            |s| *s.release.words.last_mut().unwrap() += Fr::from(1),
            true,
        ),
    ];
    for (k, (change, tail)) in changes.into_iter().enumerate() {
        let mut other = p.statement.clone();
        change(&mut other);
        let moved = other.public();
        assert_ne!(moved[..prefix], public[..prefix], "change {k}");
        assert_eq!(moved[prefix] != public[prefix], tail, "change {k}");
        if tail {
            let mut bad = z.clone();
            bad[1..t.inputs].copy_from_slice(&moved);
            assert!(t.check(&bad).is_err(), "change {k}");
        }
    }
    // The tail words come first among the private wires. Their sponge ties
    // them, padding included, to the last input. Sample all three lanes.
    let tail = &words[prefix..];
    assert_eq!(z[t.inputs..t.inputs + tail.len()], tail[..]);
    let mut bad = z.clone();
    let n = tail.len();
    for i in (0..n).step_by(7).chain([n - 3, n - 2, n - 1]) {
        bad[t.inputs + i] += Fr::from(1);
        assert!(t.check(&bad).is_err(), "tail word {i}");
        bad[t.inputs + i] = z[t.inputs + i];
    }
    // A forged tail with a recomputed fold opens the hash, but the relation
    // still reads every word of it.
    let mut forged = z.clone();
    forged[t.inputs + n - 1] += Fr::from(1);
    forged[t.inputs - 1] = {
        let mut tagged = vec![Fr::from(u64::from_be_bytes(*b"EXACTPI2"))];
        tagged.extend(&forged[t.inputs..t.inputs + n]);
        sparq_zk::poseidon2::hash(&tagged)
    };
    assert!(t.check(&forged).is_err());
}

// Report rows, public inputs and domain of one circuit for each family of
// query. Run with --nocapture to read them.
#[test]
fn fixture_rows_and_domains() {
    let snapshot = checks::snapshot();
    let checked = age(|_| ())
        .subject_age("2009-05-23", 1, vec![snapshot.digest()])
        .unwrap();
    let join = "SELECT ?a ?v { ?s :account ?a . ?s :amount ?v }";
    let ordered = "SELECT ?s ?v { ?s :amount ?v } ORDER BY ?v ?s LIMIT 4";
    let numeric = |slots| {
        let mut r = req(ordered, slots);
        for issuer in &mut r.issuers {
            issuer.schema = columns::NUMERIC_SCHEMA;
        }
        r
    };
    // Status checks, a trust list and holder binding over four slots.
    let checks = |query: Option<&str>| {
        let mut r = checks::policy(&snapshot);
        r.max_credentials = 4;
        if let Some(q) = query {
            let bag = req(q, 4);
            r.query = bag.query;
            r.max_results = bag.max_results;
            r.max_bytes = bag.max_bytes;
        }
        r
    };
    let linked = |r: Request| Shape {
        linkable: true,
        ..r.shape().unwrap()
    };
    for (name, shape) in [
        ("age", age(|_| ()).shape().unwrap()),
        ("age-4", age(|r| r.max_credentials = 4).shape().unwrap()),
        ("checked age", checked.shape().unwrap()),
        ("checked scan", checks::policy(&snapshot).shape().unwrap()),
        ("checked-4", checks(None).shape().unwrap()),
        ("multi-4", checks(Some(C)).shape().unwrap()),
        ("linkable age", linked(age(|_| ()))),
        ("ask", req(B, 1).shape().unwrap()),
        ("ask-4", req(B, 4).shape().unwrap()),
        ("bag", req(C, 1).shape().unwrap()),
        ("bag-4", req(C, 4).shape().unwrap()),
        ("group", req(D, 1).shape().unwrap()),
        ("group-4", req(D, 4).shape().unwrap()),
        ("join", req(join, 1).shape().unwrap()),
        ("ordered", numeric(1).shape().unwrap()),
        ("ordered-4", short_iris(numeric(4)).shape().unwrap()),
        ("wide result", req(WIDE, 1).shape().unwrap()),
    ] {
        let (rows, inputs, domain) = crate::artifacts::dimensions(shape.check().unwrap());
        println!("{name:14} rows {rows:7} inputs {inputs:4} domain {domain}");
        assert!(rows + inputs < domain && 2 * (rows + inputs + 1) > domain);
    }
}
