use super::*;
use crate::joint::link::Local;
use rand::{rngs::StdRng, SeedableRng};
use std::sync::{Arc, Mutex};

/// Run the same program as three parties, one thread each.
pub(super) fn trio<T: Send>(f: impl Fn(Party<'_>) -> T + Sync) -> [T; 3] {
    let f = &f;
    let results = std::thread::scope(|s| {
        let threads: Vec<_> = Local::trio()
            .into_iter()
            .enumerate()
            .map(|(id, mut link)| {
                s.spawn(move || {
                    f(Party::join(id, &mut link, &[7; 32], [[0; 32]; 2])
                        .unwrap()
                        .0)
                })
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
        assert_eq!(p.open_sums(Zeroizing::new(sums)).unwrap(), expected);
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
        let runs: Vec<Secret<[Share; 2]>> = lengths
            .iter()
            .map(|&n| {
                let u: Vec<Fr> = (0..n).map(|i| step(i).0).collect();
                let w: Vec<Fr> = (0..n).map(|i| step(i).1).collect();
                let pairs = split(&u, p.id).into_iter().zip(split(&w, p.id));
                secret(pairs.map(|(u, w)| [u, w]))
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
        bits.iter().map(|b| p.open(b).unwrap()).collect::<Vec<_>>()
    }) {
        for (x, bits) in v.iter().zip(opened) {
            for (i, b) in bits.iter().enumerate() {
                assert_eq!(*b, Fr::from(x.into_bigint().get_bit(i)), "{x} {i}");
            }
        }
    }
}

// Whether each party refuses to join with its tag and component digests.
fn refusals(tag: impl Fn(usize) -> u8 + Sync, held: impl Fn(usize) -> [u8; 2] + Sync) -> [bool; 3] {
    let (tag, held) = (&tag, &held);
    std::thread::scope(|s| {
        let threads: Vec<_> = Local::trio()
            .into_iter()
            .enumerate()
            .map(|(id, mut link)| {
                s.spawn(move || {
                    let held = held(id).map(|b| [b; 32]);
                    Party::join(id, &mut link, &[tag(id); 32], held).is_err()
                })
            })
            .collect();
        let out: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        out.try_into().unwrap()
    })
}

#[test]
fn parties_with_different_tags_or_components_stop() {
    let id = |i: usize| i as u8;
    let own = |i: usize| [i, (i + 1) % 3].map(id);
    assert_eq!(refusals(|_| 0, own), [false; 3]);
    assert_eq!(refusals(|i| u8::from(i == 2), own), [true; 3]);
    // One party has another copy of one component than its other holder.
    for party in 0..3 {
        for side in 0..2 {
            let changed = |i| {
                let mut held = own(i);
                held[side] ^= if i == party { 8 } else { 0 };
                held
            };
            let other = (party + if side == 0 { 2 } else { 1 }) % 3;
            // The third stops too if one of them hangs up before it sends.
            let refused = refusals(|_| 0, changed);
            assert!(refused[party] && refused[other], "{party} {side}");
        }
    }
}

/// A link that keeps a copy of what it sends.
struct Recorder {
    inner: Local,
    sent: Arc<Mutex<Vec<Vec<u8>>>>,
}
impl Link for Recorder {
    fn send(&mut self, to: usize, message: Vec<u8>) -> Result<()> {
        self.sent.lock().unwrap().push(message.clone());
        self.inner.send(to, message)
    }
    fn receive(&mut self, from: usize) -> Result<Vec<u8>> {
        self.inner.receive(from)
    }
}

/// Every message is a summand plus the next values of the party's streams,
/// which the test draws from its own copy of them. A mask that is missing,
/// wrong or used twice shows here and in no result.
#[test]
fn every_summand_leaves_with_a_fresh_mask() {
    let v = &samples()[..5];
    let w = &samples()[3..8];
    let words = |n: u64| [n, !n, n << 40, 7];
    std::thread::scope(|s| {
        for (id, inner) in Local::trio().into_iter().enumerate() {
            s.spawn(move || {
                let sent = Arc::new(Mutex::new(vec![]));
                let mut link = Recorder {
                    inner,
                    sent: sent.clone(),
                };
                let streams = || {
                    [id, (id + 1) % 3].map(|component| Stream::new(&[component as u8; 32], b"test"))
                };
                let mut twin = streams();
                let mut p = Party {
                    id,
                    link: &mut link,
                    seeds: streams(),
                    traffic: Traffic::default(),
                };
                let take = || std::mem::take(&mut *sent.lock().unwrap());
                let fields = |bytes: &[u8]| from_bytes::<Fr>(bytes, bytes.len() / 32).unwrap();
                let pairs: Vec<_> = split(v, id).into_iter().zip(split(w, id)).collect();
                let raw: Vec<Fr> = pairs.iter().map(|(x, y)| Party::cross(x, y)).collect();
                // Twice, so that a mask used again would show.
                for _ in 0..2 {
                    let mut masked = || -> Vec<Fr> {
                        let mask = |r: &Fr| *r + twin[0].field::<Fr>() - twin[1].field::<Fr>();
                        raw.iter().map(mask).collect()
                    };
                    p.multiply(&pairs).unwrap();
                    let messages = take();
                    assert_eq!(messages.len(), 1);
                    assert_eq!(fields(&messages[0]), masked());

                    p.open_sums(Zeroizing::new(raw.clone())).unwrap();
                    let expected = masked();
                    for message in take() {
                        assert_eq!(fields(&message), expected);
                    }

                    let g = G1Affine::generator();
                    let _ = p.open_point(g * raw[0]).unwrap();
                    let mask: Fr = twin[0].field::<Fr>() - twin[1].field::<Fr>();
                    let expected = to_bytes(&[(g * (raw[0] + mask)).into_affine()]);
                    assert_eq!(take(), [expected.clone(), expected]);

                    // The bits, of which party 2 holds different components.
                    let x: Bits = [words(id as u64 + 3), words(id as u64 + 4)];
                    let y: Bits = [words(id as u64 + 9), words(id as u64 + 5)];
                    for width in [4, 1] {
                        p.and(&[(x, y); 3], width).unwrap();
                        let raw: [u64; 4] = std::array::from_fn(|k| {
                            (x[0][k] & y[0][k]) ^ (x[0][k] & y[1][k]) ^ (x[1][k] & y[0][k])
                        });
                        let expected: Vec<_> = (0..3)
                            .map(|_| xor(&raw, &xor(&twin[0].words(), &twin[1].words())))
                            .collect();
                        assert_eq!(take(), [words_to_bytes(&expected, width)]);
                    }

                    // Party 0 sends party 1 a pad that only party 2 shares.
                    p.deal(3, |i| v[i]).unwrap();
                    p.deal_bits(3, |i| words(i as u64)).unwrap();
                    match id {
                        0 => {
                            let a: Vec<Fr> = v[..3].iter().map(|x| x - &twin[0].field()).collect();
                            let b = [0, 1, 2].map(|i| xor(&words(i), &twin[0].words()));
                            assert_eq!(take(), [to_bytes(&a), words_to_bytes(&b, 4)]);
                        }
                        1 => assert!(take().is_empty()),
                        _ => {
                            for _ in 0..3 {
                                let _: Fr = twin[1].field();
                            }
                            for _ in 0..3 {
                                twin[1].words();
                            }
                            assert!(take().is_empty());
                        }
                    }
                }
            });
        }
    });
}

/// The product that a zero test opens has a new random factor each time.
#[test]
fn a_zero_test_opens_no_function_of_its_input() {
    let v = samples();
    let sent: [_; 3] = std::array::from_fn(|_| Arc::new(Mutex::new(vec![])));
    let mut opened = vec![];
    for _ in 0..2 {
        std::thread::scope(|s| {
            for (id, inner) in Local::trio().into_iter().enumerate() {
                let (v, sent) = (&v, sent[id].clone());
                s.spawn(move || {
                    let mut link = Recorder { inner, sent };
                    let join = Party::join(id, &mut link, &[7; 32], [[0; 32]; 2]);
                    let shares = split(v, id);
                    join.unwrap().0.nonzero(&shares).unwrap();
                });
            }
        });
        let mut sums = vec![Fr::ZERO; v.len()];
        for sent in &sent {
            let last = std::mem::take(&mut *sent.lock().unwrap()).pop().unwrap();
            for (sum, x) in sums
                .iter_mut()
                .zip(from_bytes::<Fr>(&last, v.len()).unwrap())
            {
                *sum += x;
            }
        }
        opened.extend(sums);
    }
    let distinct: std::collections::HashSet<_> = opened.iter().chain(&v).collect();
    // The samples hold zero twice.
    assert_eq!(distinct.len(), 3 * v.len() - 1);
}
