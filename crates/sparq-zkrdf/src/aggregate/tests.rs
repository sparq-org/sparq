use super::*;
use crate::placeholder;

const MIN: i64 = i64::MIN;
const MAX: i64 = i64::MAX;

fn key(i: usize) -> RangeKey {
    RangeKey {
        node: placeholder(i as u128),
        variable: format!("v{i}"),
        scope: i % 3,
    }
}

// The proof with the BBS response of each message, as a signature proof
// would give it under the final challenge.
struct Proved {
    statements: Vec<(Bounds, Scalar)>,
    proof: Option<Aggregate>,
    c: Scalar,
}

fn prove_values(prefix: &[u8], ranges: &[(Kind, i64, i64, i64)]) -> Result<Proved> {
    let mut secrets = Vec::new();
    let mut messages = Vec::new();
    for (i, &(kind, lo, hi, x)) in ranges.iter().enumerate() {
        let bounds = Bounds {
            kind: kind.family(),
            lo,
            hi,
        };
        let mask = random();
        messages.push((bounds, mask, kind.encode(x)));
        secrets.push((key(i), bounds, Secret { kind, x, mask }));
    }
    let (c, proof) = prove(prefix.to_vec(), secrets)?;
    let statements = messages
        .into_iter()
        .map(|(bounds, mask, m)| (bounds, mask + c * m))
        .collect();
    Ok(Proved {
        statements,
        proof,
        c,
    })
}

fn check(prefix: &[u8], p: &Proved) -> Result<()> {
    verify(prefix.to_vec(), p.proof.as_ref(), &p.statements, p.c)
}

#[test]
fn every_kind_and_domain_edge_verifies() {
    let mut cases = Vec::new();
    for kind in [Kind::Integer, Kind::UnsignedInt] {
        let edges = [
            (MIN, MAX, MIN),
            (MIN, MAX, MAX),
            (MIN, MAX, 0),
            (MIN, MIN, MIN),
            (MAX, MAX, MAX),
            (18, 18, 18),
            (18, 65, 18),
            (18, 65, 65),
            (-5, 5, -1),
        ];
        cases.extend(edges.map(|(lo, hi, x)| (kind, lo, hi, x)));
    }
    for kind in [Kind::Date, Kind::DateTime] {
        let edges = [(MIN, MAX, MIN), (MIN, MAX, MAX), (7, 7, 7), (0, 100, 50)];
        cases.extend(edges.map(|(lo, hi, x)| (kind, lo, hi, x)));
    }
    for case in &cases {
        let p = prove_values(b"one", std::slice::from_ref(case)).unwrap();
        assert_eq!(check(b"one", &p), Ok(()), "{case:?}");
    }
    let p = prove_values(b"all", &cases).unwrap();
    assert_eq!(p.proof.as_ref().unwrap().rounds.len(), rounds(cases.len()));
    assert_eq!(check(b"all", &p), Ok(()));
}

#[test]
fn any_number_of_ranges_up_to_the_limit_verifies() {
    for k in [0, 1, 2, 3, 4, 5, 8, 20] {
        let ranges: Vec<_> = (0..k as i64).map(|i| (Kind::Integer, -i, i, i)).collect();
        let p = prove_values(b"many", &ranges).unwrap();
        assert_eq!(p.proof.is_none(), k == 0);
        assert_eq!(check(b"many", &p), Ok(()));
        // Another transcript gives other challenges.
        assert_eq!(check(b"other", &p), Err(Error::InvalidProof));
    }
    let over: Vec<_> = (0..=MAX_RANGES).map(|_| (Kind::Date, 0, 1, 1)).collect();
    assert!(matches!(prove_values(b"", &over), Err(Error::Capacity)));
}

#[test]
fn a_value_outside_its_bounds_is_refused_or_rejected() {
    for (lo, hi, x) in [(18, 65, 17), (18, 65, 66), (5, 4, 4), (MIN + 1, MAX, MIN)] {
        let refused = prove_values(b"", &[(Kind::Integer, lo, hi, x)]);
        assert!(matches!(refused, Err(Error::InvalidProof)));
    }
    // A date cannot open against an integer bound.
    let mismatched = vec![(
        key(0),
        Bounds {
            kind: Kind::Integer,
            lo: 0,
            hi: 9,
        },
        Secret {
            kind: Kind::Date,
            x: 1,
            mask: random(),
        },
    )];
    assert!(matches!(
        prove(vec![], mismatched),
        Err(Error::InvalidProof)
    ));
    // A proof for x = lo or x = hi fails once the bound excludes x.
    for (lo, hi, x, narrower) in [(18, 65, 18, (19, 65)), (18, 65, 65, (18, 64))] {
        let mut p = prove_values(b"", &[(Kind::Integer, lo, hi, x)]).unwrap();
        assert_eq!(check(b"", &p), Ok(()));
        (p.statements[0].0.lo, p.statements[0].0.hi) = narrower;
        assert_eq!(check(b"", &p), Err(Error::InvalidProof));
    }
}

// A prover that ignores the bounds commits to the low bits of a distance
// that wrapped around. Neither the link nor the bits can hide that.
#[test]
fn a_forged_proof_outside_the_bounds_is_rejected() {
    FORGING.set(true);
    for (kind, lo, hi, x) in [
        (Kind::Integer, 18, 65, 17),
        (Kind::Integer, 18, 65, 66),
        (Kind::Integer, 0, MAX, MIN),
        (Kind::Integer, 5, 4, 4),
        (Kind::Date, 10, 20, 9),
        (Kind::DateTime, MIN, 0, MAX),
    ] {
        let p = prove_values(b"", &[(kind, lo, hi, x), (Kind::Integer, 0, 9, 1)]).unwrap();
        assert_eq!(
            check(b"", &p),
            Err(Error::InvalidProof),
            "{x} in {lo}..={hi}"
        );
    }
    // The same prover makes valid proofs inside the bounds.
    let p = prove_values(b"", &[(Kind::Integer, 18, 65, 18)]).unwrap();
    assert_eq!(check(b"", &p), Ok(()));
    FORGING.set(false);
}

#[test]
fn every_altered_element_is_rejected() {
    let ranges = [(Kind::Integer, 18, MAX, 40), (Kind::Date, 0, 900, 30)];
    let p = prove_values(b"", &ranges).unwrap();
    assert_eq!(check(b"", &p), Ok(()));
    let alterations: &[fn(&mut Aggregate)] = &[
        |a| a.a += Point::generator(),
        |a| a.s += Point::generator(),
        |a| a.t1 += Point::generator(),
        |a| a.t2 += Point::generator(),
        |a| a.tau += curve::ONE,
        |a| a.mu += curve::ONE,
        |a| a.t += curve::ONE,
        |a| a.ends[0] += curve::ONE,
        |a| a.ends[1] += curve::ONE,
        |a| a.rounds[0].l += Point::generator(),
        |a| a.rounds[3].r += Point::generator(),
        |a| a.rounds.swap(0, 1),
        |a| a.ranges[0].1.commitment += Point::generator(),
        |a| a.ranges[1].1.response += curve::ONE,
        |a| a.ranges.swap(0, 1),
        |a| a.ends.swap(0, 1),
    ];
    for (i, alter) in alterations.iter().enumerate() {
        let mut q = Proved {
            statements: p.statements.clone(),
            proof: p.proof.clone(),
            c: p.c,
        };
        alter(q.proof.as_mut().unwrap());
        assert_eq!(check(b"", &q), Err(Error::InvalidProof), "alteration {i}");
    }
    let mut q = Proved {
        statements: p.statements.clone(),
        proof: p.proof.clone(),
        c: p.c + curve::ONE,
    };
    assert_eq!(check(b"", &q), Err(Error::InvalidProof));
    q.c = p.c;
    // Swapped statements, swapped bounds and another response.
    q.statements.swap(0, 1);
    assert_eq!(check(b"", &q), Err(Error::InvalidProof));
    q.statements = p.statements.clone();
    let bounds = &mut q.statements[1].0;
    (bounds.lo, bounds.hi) = (bounds.hi, bounds.lo);
    assert_eq!(check(b"", &q), Err(Error::InvalidProof));
    q.statements = p.statements.clone();
    q.statements[0].1 += curve::ONE;
    assert_eq!(check(b"", &q), Err(Error::InvalidProof));
    // The kind of a bound sets its scale and its tag.
    q.statements = p.statements.clone();
    q.statements[1].0.kind = Kind::DateTime;
    assert_eq!(check(b"", &q), Err(Error::InvalidProof));
}

// With the challenges of the honest proof, each change breaks one of the
// two merged equations.
#[test]
fn the_merged_equation_needs_every_element() {
    let ranges = [
        (Kind::UnsignedInt, 18, MAX, 40),
        (Kind::DateTime, 0, 900, 30),
    ];
    let p = prove_values(b"", &ranges).unwrap();
    let proof = p.proof.as_ref().unwrap();
    let bounds: Vec<_> = p.statements.iter().map(|(bounds, _)| *bounds).collect();
    let public: Vec<_> = p
        .statements
        .iter()
        .zip(&proof.ranges)
        .map(|((bounds, response), (_, opening))| {
            let nonce = G.mul(&bounds.kind.scale(*response)) + H.mul(&opening.response)
                - curve::sum(&[opening.commitment], &[p.c]);
            (*bounds, opening.commitment, nonce)
        })
        .collect();
    let mut transcript = Vec::new();
    statements(&mut transcript, &public);
    let challenges = Challenges::of(transcript, proof).unwrap();
    assert_eq!(challenges.c, p.c);
    assert!(holds(proof, &bounds, &challenges));
    let other = Point::generator();
    let one = curve::ONE;
    let alterations: [&dyn Fn(&mut Aggregate); 15] = [
        &|a| a.a += other,
        &|a| a.s += other,
        &|a| a.t1 += other,
        &|a| a.t2 += other,
        &|a| a.tau += one,
        &|a| a.mu += one,
        &|a| a.t += one,
        &|a| a.ends[0] += one,
        &|a| a.ends[1] += one,
        &|a| a.rounds[0].l += other,
        &|a| a.rounds[7].r += other,
        &|a| a.rounds.swap(0, 1),
        &|a| a.ranges[0].1.commitment += other,
        &|a| a.ranges.swap(0, 1),
        &|a| a.ends.swap(0, 1),
    ];
    for (i, alter) in alterations.iter().enumerate() {
        let mut altered = proof.clone();
        alter(&mut altered);
        assert!(!holds(&altered, &bounds, &challenges), "alteration {i}");
    }
    for i in 0..2 {
        let mut shifted = bounds.clone();
        shifted[i].lo -= 1;
        assert!(!holds(proof, &shifted, &challenges), "bound {i}");
    }
    let mut swapped = bounds.clone();
    swapped.swap(0, 1);
    assert!(!holds(proof, &swapped, &challenges));
}

#[test]
fn wrong_lengths_and_identity_points_are_rejected() {
    let ranges = [(Kind::Integer, 0, 10, 3)];
    let p = prove_values(b"", &ranges).unwrap();
    let variant = |alter: &dyn Fn(&mut Proved)| {
        let mut q = Proved {
            statements: p.statements.clone(),
            proof: p.proof.clone(),
            c: p.c,
        };
        alter(&mut q);
        check(b"", &q)
    };
    let round = || Round {
        l: Point::generator(),
        r: Point::generator(),
    };
    let proof = |q: &mut Proved| q.proof.as_mut().unwrap().clone();
    assert_eq!(
        variant(&|q| {
            let mut a = proof(q);
            a.rounds.pop();
            q.proof = Some(a);
        }),
        Err(Error::InvalidProof)
    );
    assert_eq!(
        variant(&|q| {
            let mut a = proof(q);
            a.rounds.push(round());
            q.proof = Some(a);
        }),
        Err(Error::InvalidProof)
    );
    // One statement too many or too few, and no proof at all.
    assert_eq!(
        variant(&|q| q.statements.push(q.statements[0])),
        Err(Error::InvalidProof)
    );
    assert_eq!(variant(&|q| q.statements.clear()), Err(Error::InvalidProof));
    assert_eq!(variant(&|q| q.proof = None), Err(Error::InvalidProof));
    for i in 0..4 {
        let identity = |a: &mut Aggregate| {
            let point = [&mut a.a, &mut a.s, &mut a.t1, &mut a.rounds[0].r];
            *point.into_iter().nth(i).unwrap() = Point::identity();
        };
        assert_eq!(
            variant(&|q| identity(q.proof.as_mut().unwrap())),
            Err(Error::InvalidProof)
        );
    }
    assert_eq!(
        variant(&|q| q.proof.as_mut().unwrap().ranges[0].1.commitment = Point::identity()),
        Err(Error::InvalidProof)
    );
    // An empty proof has no field at all.
    let empty = prove_values(b"", &[]).unwrap();
    assert!(empty.proof.is_none());
    let mut q = Proved {
        statements: Vec::new(),
        proof: p.proof.clone(),
        c: empty.c,
    };
    assert_eq!(check(b"", &q), Err(Error::InvalidProof));
    q.proof = None;
    assert_eq!(check(b"", &q), Ok(()));
}

#[test]
fn the_size_model_matches_the_encoding() {
    for k in [1, 2, 3, 5, 9, 20] {
        let ranges: Vec<_> = (0..k as i64).map(|i| (Kind::Date, 0, i, i)).collect();
        let p = prove_values(b"", &ranges).unwrap();
        let proof = p.proof.unwrap();
        let actual = crate::encode_presentation(&proof).unwrap().len();
        let entries: usize = proof
            .ranges
            .iter()
            .map(|(key, _)| entry_bytes(key.clone()))
            .sum();
        assert_eq!(
            actual + ",\"range_proof\":".len(),
            tail_bytes(k) + entries,
            "{k}"
        );
        let keys = proof.ranges.iter().map(|(key, _)| key.clone()).collect();
        let sample = size_sample(keys).unwrap().unwrap();
        assert_eq!(crate::encode_presentation(&sample).unwrap().len(), actual);
        assert!(tail_bytes(k + 1) >= tail_bytes(k));
    }
    assert_eq!(tail_bytes(0), 0);
    let keys = (0..=MAX_RANGES).map(key).collect();
    assert!(matches!(size_sample(keys), Err(Error::Capacity)));
}

// The verifier rebuilds the same generators that the prover used, and
// the generators of other tags or labels differ.
#[test]
fn generators_extend_one_sequence() {
    let short = generators(4);
    let long = generators(8);
    assert_eq!(short[..], long[..4]);
    let mut all: Vec<_> = long.iter().flatten().map(curve::compress).collect();
    all.push(curve::compress(&U));
    all.push(curve::compress(&H.point));
    all.push(curve::compress(&G.point));
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), 2 * 8 + 3);
}
