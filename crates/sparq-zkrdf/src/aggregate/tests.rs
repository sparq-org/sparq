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

fn spans(statements: &[(Bounds, Scalar)]) -> Vec<Span> {
    let spans = statements.iter().map(|(bounds, _)| Span::new(*bounds));
    spans.map(Option::unwrap).collect()
}

fn check(prefix: &[u8], p: &Proved) -> Result<()> {
    verify(prefix.to_vec(), p.proof.as_ref(), &p.statements, p.c)
}

// Every distance up to d is the sum of the weights that `bits` names, and
// no choice of weights leaves the range.
#[test]
fn the_weights_reach_exactly_the_distances_of_a_range() {
    let span = |d| Span {
        kind: Kind::Integer,
        lo: 0,
        d,
    };
    let sum = |span: Span, bits: &mut dyn Iterator<Item = bool>| -> u128 {
        let chosen = span.weights().zip(bits).filter(|(_, bit)| *bit);
        chosen.map(|(weight, _)| weight).sum()
    };
    let named = |span: Span, distance| {
        let bits: Vec<_> = span.bits(distance).map(bool::from).collect();
        assert_eq!(bits.len(), span.width());
        sum(span, &mut bits.into_iter())
    };
    for d in 0..=1100 {
        let span = span(d);
        assert_eq!(span.weights().count(), span.width());
        assert_eq!(span.weights().sum::<u128>(), d);
        assert!(span.width() == 1 || span.weights().all(|w| w > 0));
        let reached: std::collections::BTreeSet<_> = (0..1u32 << span.width())
            .map(|choice| sum(span, &mut (0..).map(|i| choice >> i & 1 == 1)))
            .collect();
        assert!(reached.into_iter().eq(0..=d), "{d}");
        assert!((0..=d).all(|distance| named(span, distance) == distance));
    }
    for w in 11..=66 {
        let power = 1u128 << (w - 1);
        for d in [
            power,
            power + 1,
            power + power / 3,
            2 * power - 2,
            2 * power - 1,
        ] {
            let span = span(d);
            assert_eq!(span.width(), w);
            assert_eq!(span.weights().sum::<u128>(), d);
            let last = span.weights().last().unwrap();
            assert!((1..=power).contains(&last));
            let edges = [0, 1, last - 1, last, power - 1, power, d - 1, d];
            for distance in edges.into_iter().chain([d / 2, d / 3, d / 5 * 4]) {
                assert_eq!(named(span, distance), distance, "{distance} of {d}");
            }
        }
    }
}

// The interval holds the ordinal of each literal in the bounds and of no
// other one, and an open bound needs few bits.
#[test]
fn an_interval_holds_exactly_the_literals_in_its_bounds() {
    let bounds = |kind, lo, hi| Bounds { kind, lo, hi };
    let max = i64::from(u32::MAX);
    for kind in [Kind::Integer, Kind::Date, Kind::DateTime] {
        let [least, greatest] = kind.values();
        let mut values = vec![least, greatest, -5, 0, 18, max];
        for v in values.clone() {
            values.extend([v.checked_sub(1), v.checked_add(1)].into_iter().flatten());
        }
        values.extend([MIN, MAX]);
        values.sort_unstable();
        values.dedup();
        for &lo in &values {
            for &hi in &values {
                let interval = bounds(kind, lo, hi).interval();
                let mut inside = 0;
                for &x in &values {
                    for subtype in [kind, Kind::UnsignedInt] {
                        let [least, greatest] = subtype.values();
                        if subtype.family() != kind || !(least..=greatest).contains(&x) {
                            continue;
                        }
                        let ordinal = subtype.ordinal(x);
                        let held =
                            interval.is_some_and(|[from, d]| (from..=from + d).contains(&ordinal));
                        assert_eq!(held, (lo..=hi).contains(&x), "{x} in {lo}..={hi}");
                        // Both ends belong to a literal.
                        inside += interval.map_or(0, |[from, d]| {
                            u8::from(ordinal == from) + u8::from(ordinal == from + d)
                        });
                    }
                }
                assert_eq!(inside, if interval.is_some() { 2 } else { 0 });
            }
        }
    }
    for (kind, lo, hi, expected) in [
        (Kind::Integer, 18, 65, 7),
        (Kind::Integer, 18, 18, 1),
        (Kind::Integer, MAX, MAX, 1),
        (Kind::Integer, 0, MAX, 64),
        (Kind::Integer, MIN, -1, 64),
        (Kind::Integer, MIN, 65, 65),
        (Kind::Integer, MIN, MAX, 65),
        (Kind::Date, MIN, MAX, 22),
        (Kind::DateTime, MIN, MAX, 51),
    ] {
        assert_eq!(width(bounds(kind, lo, hi)), expected, "{lo}..={hi}");
    }
}

// The signed literals of each kind end exactly where the interval says.
#[test]
fn the_values_of_a_kind_are_those_of_its_literals() {
    let number = |text: &str, datatype: &str| {
        let datatype = format!("http://www.w3.org/2001/XMLSchema#{datatype}");
        let datatype = oxrdf::NamedNode::new_unchecked(datatype);
        crate::filters::number(&oxrdf::Literal::new_typed_literal(text, datatype))
    };
    for (first, last, before, after, datatype) in [
        (
            "-9223372036854775808",
            "9223372036854775807",
            "-9223372036854775809",
            "9223372036854775808",
            "integer",
        ),
        ("0", "4294967295", "-1", "4294967296", "unsignedInt"),
        (
            "0001-01-01",
            "9999-12-31",
            "0000-12-31",
            "10000-01-01",
            "date",
        ),
    ] {
        let (kind, least) = number(first, datatype).unwrap();
        assert_eq!([least, number(last, datatype).unwrap().1], kind.values());
        assert_eq!(number(before, datatype), None);
        assert_eq!(number(after, datatype), None);
    }
    // A time names its zone and its datatype inside the block of a second.
    let [least, greatest] = Kind::DateTime.values();
    let [first, last] = [
        ("0001-01-01T00:00:00+14:00", "dateTime"),
        ("9999-12-31T23:59:59-14:00", "dateTimeStamp"),
    ]
    .map(|(text, datatype)| number(text, datatype).unwrap().1);
    assert_eq!(first.div_euclid(4096) * 4096, least);
    assert_eq!(last.div_euclid(4096) * 4096 + 4095, greatest);
    assert_eq!(number("0000-12-31T23:59:59-14:00", "dateTime"), None);
    assert_eq!(number("10000-01-01T00:00:00+14:00", "dateTime"), None);
}

#[test]
fn every_kind_and_domain_edge_verifies() {
    let mut cases = Vec::new();
    for kind in [Kind::Integer, Kind::UnsignedInt, Kind::Date, Kind::DateTime] {
        let [least, greatest] = kind.values();
        let edges = [
            (MIN, MAX, least),
            (MIN, MAX, greatest),
            (MIN, MAX, 0),
            (least, least, least),
            (greatest, greatest, greatest),
            (MIN, 0, 0),
            (0, MAX, 0),
            (18, 18, 18),
            (18, 65, 18),
            (18, 65, 65),
            (-5, 5, 1),
        ];
        cases.extend(edges.map(|(lo, hi, x)| (kind, lo, hi, x)));
    }
    for case in &cases {
        let p = prove_values(b"one", std::slice::from_ref(case)).unwrap();
        assert_eq!(check(b"one", &p), Ok(()), "{case:?}");
    }
    let p = prove_values(b"all", &cases).unwrap();
    let used: usize = spans(&p.statements).iter().map(Span::width).sum();
    let rounds = used.next_power_of_two().ilog2() as usize;
    assert_eq!(p.proof.as_ref().unwrap().rounds.len(), rounds);
    assert_eq!(check(b"all", &p), Ok(()));
}

#[test]
fn any_number_of_ranges_verifies_up_to_the_length_limit() {
    for k in [0, 1, 2, 3, 4, 5, 8, 20] {
        let ranges: Vec<_> = (0..k as i64).map(|i| (Kind::Integer, -i, i, i)).collect();
        let p = prove_values(b"many", &ranges).unwrap();
        assert_eq!(p.proof.is_none(), k == 0);
        assert_eq!(check(b"many", &p), Ok(()));
        // Another transcript gives other challenges.
        assert_eq!(check(b"other", &p), Err(Error::InvalidProof));
    }
    // One range too many for the vector, whatever the width of each.
    for (lo, hi) in [(0, MAX), (4, 4)] {
        let bounds = Bounds {
            kind: Kind::Date,
            lo,
            hi,
        };
        let most = MAX_POSITIONS / width(bounds);
        assert!(length(&vec![Span::new(bounds).unwrap(); most]).is_ok());
        let over = vec![(Kind::Date, lo, hi, 4); most + 1];
        assert!(matches!(prove_values(b"", &over), Err(Error::Capacity)));
        let p = prove_values(b"", &[(Kind::Date, lo, hi, 4)]).unwrap();
        let statements = vec![(bounds, curve::ONE); most + 1];
        let refused = verify(vec![], p.proof.as_ref(), &statements, p.c);
        assert_eq!(refused, Err(Error::Capacity));
    }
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
        (Kind::Date, 10, 20, 9),
        (Kind::DateTime, MIN, 0, 1),
        (Kind::Integer, MAX, MAX, MIN),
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
    let spans = spans(&p.statements);
    let n = length(&spans).unwrap();
    let public: Vec<_> = p
        .statements
        .iter()
        .zip(&proof.ranges)
        .map(|((bounds, response), (_, opening))| {
            let nonce = G.mul(&bounds.kind.scale(*response)) + H.mul(&opening.response)
                - curve::sum(&[opening.commitment], &[p.c]);
            (Span::new(*bounds).unwrap(), opening.commitment, nonce)
        })
        .collect();
    let mut transcript = Vec::new();
    statements(&mut transcript, n, &public);
    let challenges = Challenges::of(transcript, proof).unwrap();
    assert_eq!(challenges.c, p.c);
    assert!(holds(proof, &spans, n, &challenges));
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
        &|a| a.rounds[6].r += other,
        &|a| a.rounds.swap(0, 1),
        &|a| a.ranges[0].1.commitment += other,
        &|a| a.ranges.swap(0, 1),
        &|a| a.ends.swap(0, 1),
    ];
    for (i, alter) in alterations.iter().enumerate() {
        let mut altered = proof.clone();
        alter(&mut altered);
        assert!(!holds(&altered, &spans, n, &challenges), "alteration {i}");
    }
    for i in 0..2 {
        for change in [|s: &mut Span| s.lo -= 1, |s: &mut Span| s.d += 1] {
            let mut changed = spans.clone();
            change(&mut changed[i]);
            assert!(!holds(proof, &changed, n, &challenges), "range {i}");
        }
    }
    let mut swapped = spans.clone();
    swapped.swap(0, 1);
    assert!(!holds(proof, &swapped, n, &challenges));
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
        let used = spans(&p.statements).iter().map(Span::width).sum();
        let proof = p.proof.unwrap();
        let actual = crate::encode_presentation(&proof).unwrap().len();
        let keys = || proof.ranges.iter().map(|(key, _)| key.clone());
        let entries: usize = keys().map(entry_bytes).sum();
        assert_eq!(
            actual + ",\"range_proof\":".len(),
            tail_bytes(used) + entries,
            "{k}"
        );
        let sample = size_sample(keys().collect(), used).unwrap().unwrap();
        assert_eq!(crate::encode_presentation(&sample).unwrap().len(), actual);
    }
    assert_eq!(tail_bytes(0), 0);
    assert!((0..=MAX_POSITIONS).all(|n| tail_bytes(n) <= tail_bytes(n + 1)));
    let over = size_sample(vec![key(0)], MAX_POSITIONS + 1);
    assert!(matches!(over, Err(Error::Capacity)));
}

// A range with one admitted value has one position of weight zero, so the
// vector is never empty and the commitment opens to that value.
#[test]
fn ranges_of_a_single_value_need_no_exception() {
    let single = |x| (Kind::Integer, x, x, x);
    let day = (Kind::Date, 7, 7, 7);
    let wide = (Kind::Integer, 18, 65, 40);
    for (ranges, rounds) in [
        (vec![single(-5)], 0),
        (vec![single(MAX), day], 1),
        (vec![single(-5), single(-5), day], 2),
        (vec![single(-5), wide], 3),
        (vec![wide, day, wide, single(MIN)], 4),
    ] {
        let p = prove_values(b"", &ranges).unwrap();
        assert_eq!(p.proof.as_ref().unwrap().rounds.len(), rounds);
        assert_eq!(check(b"", &p), Ok(()));
        for i in 0..ranges.len() {
            for shift in [-1, 1] {
                let mut q = prove_values(b"", &ranges).unwrap();
                let bounds = &mut q.statements[i].0;
                bounds.lo = bounds.lo.saturating_add(shift);
                bounds.hi = bounds.hi.saturating_add(shift);
                if *bounds != p.statements[i].0 {
                    assert_ne!(check(b"", &q), Ok(()), "{i} {shift}");
                }
            }
            // Another value in place of the only one.
            let mut other = ranges.clone();
            other[i].3 ^= 1;
            if (other[i].1..=other[i].2).contains(&other[i].3) {
                continue;
            }
            assert!(matches!(
                prove_values(b"", &other),
                Err(Error::InvalidProof)
            ));
            FORGING.set(true);
            let forged = prove_values(b"", &other).unwrap();
            FORGING.set(false);
            assert_eq!(check(b"", &forged), Err(Error::InvalidProof));
        }
    }
}

// The verifier rebuilds the same generators that the prover used, and
// the generators of other tags or labels differ.
#[test]
fn generators_extend_one_sequence() {
    let compressed = |n| -> Vec<_> {
        let all = generators(n);
        let points = all.iter().flat_map(|b| [b[0].point, b[1].point]);
        points.map(|p| curve::compress(&p)).collect()
    };
    let mut all = compressed(8);
    assert_eq!(compressed(4)[..], all[..8]);
    all.push(curve::compress(&U));
    all.push(curve::compress(&H.point));
    all.push(curve::compress(&G.point));
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), 2 * 8 + 3);
}
