use super::*;
use crate::joint::link::Local;
use rand::{rngs::StdRng, SeedableRng};

/// Run the same program as three parties, one thread each.
pub(super) fn trio<T: Send>(f: impl Fn(Party<'_>) -> T + Sync) -> [T; 3] {
    let f = &f;
    let results = std::thread::scope(|s| {
        let threads: Vec<_> = Local::trio()
            .into_iter()
            .enumerate()
            .map(|(id, mut link)| {
                s.spawn(move || f(Party::join(id, &mut link, &[7; 32]).unwrap().0))
            })
            .collect();
        threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<Vec<_>>()
    });
    results.try_into().ok().unwrap()
}
fn split(values: &[Fr], id: usize) -> Vec<Share> {
    use ark_ff::UniformRand;
    let mut rng = StdRng::seed_from_u64(5);
    values
        .iter()
        .map(|v| {
            let (a, b) = (Fr::rand(&mut rng), Fr::rand(&mut rng));
            let all = [a, b, v - &a - b];
            [all[id], all[(id + 1) % 3]]
        })
        .collect()
}
fn samples() -> Vec<Fr> {
    use ark_ff::UniformRand;
    let mut rng = StdRng::seed_from_u64(9);
    let mut all = vec![
        Fr::ZERO,
        Fr::ONE,
        -Fr::ONE,
        Fr::from(u128::MAX),
        Fr::from(u64::MAX),
        -Fr::from(2),
    ];
    all.extend((0..20).map(|_| Fr::rand(&mut rng)));
    all.push(Fr::ZERO);
    all
}

#[test]
fn products_and_openings_agree() {
    let v = samples();
    let w: Vec<Fr> = v.iter().rev().copied().collect();
    let expected: Vec<Fr> = v.iter().zip(&w).map(|(a, b)| *a * b).collect();
    for (opened, coins) in trio(|mut p| {
        let pairs: Vec<_> = split(&v, p.id).into_iter().zip(split(&w, p.id)).collect();
        let product = p.multiply(&pairs).unwrap();
        let sums = pairs.iter().map(|(a, b)| Party::cross(a, b)).collect();
        assert_eq!(p.open_sums(sums).unwrap(), expected);
        let r = p.random();
        (p.open(&product).unwrap(), p.open(&[r]).unwrap())
    }) {
        assert_eq!(opened, expected);
        assert_ne!(coins[0], Fr::ZERO);
    }
}

#[test]
fn runs_of_every_length() {
    let v = samples();
    // Run `n` starts at the value `n` and takes `n - 1` steps.
    let step = |i: usize| (v[(i + 3) % v.len()], v[(5 * i) % v.len()]);
    let mut lengths: Vec<usize> = (1..=9).collect();
    lengths.push(100);
    for opened in trio(|mut p| {
        let runs: Vec<Vec<[Share; 2]>> = lengths
            .iter()
            .map(|&n| {
                let u: Vec<Fr> = (0..n).map(|i| step(i).0).collect();
                let w: Vec<Fr> = (0..n).map(|i| step(i).1).collect();
                let pairs = split(&u, p.id).into_iter().zip(split(&w, p.id));
                pairs.map(|(u, w)| [u, w]).collect()
            })
            .collect();
        let before = p.traffic.rounds;
        let out = p.run(&runs).unwrap();
        assert_eq!(p.traffic.rounds - before, 12);
        out.iter().map(|r| p.open(r).unwrap()).collect::<Vec<_>>()
    }) {
        for (&n, run) in lengths.iter().zip(&opened) {
            assert_eq!(run.len(), n);
            let mut x = step(0).1;
            for (i, y) in run.iter().enumerate() {
                if i > 0 {
                    x = step(i).0 * x + step(i).1;
                }
                assert_eq!(*y, x, "{n} {i}");
            }
        }
    }
}

#[test]
fn zero_tests_and_inverses() {
    let v = samples();
    for opened in trio(|mut p| {
        let shares = split(&v, p.id);
        let out = p.nonzero(&shares).unwrap();
        p.open(&out.concat()).unwrap()
    }) {
        for (x, pair) in v.iter().zip(opened.chunks(2)) {
            assert_eq!(pair[0], Fr::from(*x != Fr::ZERO), "{x}");
            assert_eq!(pair[1], x.inverse().unwrap_or(Fr::ONE), "{x}");
        }
    }
}

#[test]
fn bits_of_every_size() {
    let v = samples();
    for opened in trio(|mut p| {
        let shares = split(&v, p.id);
        let sized: Vec<_> = shares
            .into_iter()
            .enumerate()
            .map(|(i, x)| (x, [254, 126, 65, 1][i % 4]))
            .collect();
        let bits = p.decompose(&sized).unwrap();
        bits.iter()
            .map(|b| p.open(b).unwrap())
            .collect::<Vec<_>>()
    }) {
        for (x, bits) in v.iter().zip(opened) {
            for (i, b) in bits.iter().enumerate() {
                assert_eq!(*b, Fr::from(x.into_bigint().get_bit(i)), "{x} {i}");
            }
        }
    }
}

#[test]
fn parties_with_different_tags_stop() {
    std::thread::scope(|s| {
        let threads: Vec<_> = Local::trio()
            .into_iter()
            .enumerate()
            .map(|(id, mut link)| {
                s.spawn(move || Party::join(id, &mut link, &[u8::from(id == 2); 32]).is_err())
            })
            .collect();
        for t in threads {
            assert!(t.join().unwrap());
        }
    });
}
