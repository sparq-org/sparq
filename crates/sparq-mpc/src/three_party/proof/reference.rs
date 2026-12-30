//! Slow polynomial and field oracles. They materialize all coefficients,
//! including the one which is never sent.

use super::super::math::P;
use super::*;

fn schoolbook(mut x: u64, mut y: u64) -> u64 {
    let mut z = 0;
    for _ in 0..64 {
        if y & 1 != 0 {
            z ^= x;
        }
        x = if x >> 63 != 0 {
            (x << 1) ^ 0x1b
        } else {
            x << 1
        };
        y >>= 1;
    }
    z
}

#[test]
fn fields_match_schoolbook_arithmetic() {
    let mut seed = Stream::for_test(88);
    let mut data = seed.bits(4096);
    data.extend([u64::MAX, u64::MAX, u64::MAX, u64::MAX, 0, 1, 0, 0]);
    for v in data.chunks_exact(4) {
        let (a, b, c, d) = (v[0], v[1], v[2], v[3]);
        let (x, y) = (Binary(a, b), Binary(c, d));
        assert_eq!(product(a, c), schoolbook(a, c));
        assert_eq!(
            field::binary_reduce(field::portable(a, c)),
            schoolbook(a, c)
        );
        let bd = schoolbook(b, d);
        assert_eq!(
            x.mul(y),
            Binary(
                schoolbook(a, c) ^ schoolbook(bd, 1 << 63),
                schoolbook(a, d) ^ schoolbook(b, c) ^ bd
            )
        );
        assert_eq!(x.scale(d), Binary(schoolbook(a, d), bd));
        assert_eq!(x.add(y).sub(y), x);
        let (a, b, c, d, m) = (
            (a % P) as u128,
            (b % P) as u128,
            (c % P) as u128,
            (d % P) as u128,
            P as u128,
        );
        let (x, y) = (Prime(a as u64, b as u64), Prime(c as u64, d as u64));
        assert_eq!(
            x.mul(y),
            Prime(
                ((a * c + m - b * d % m) % m) as u64,
                ((a * d + b * c) % m) as u64
            )
        );
        assert_eq!(
            x.scale(d as u64),
            Prime(((a * d) % m) as u64, ((b * d) % m) as u64)
        );
        assert_eq!(x.add(y).sub(y), x);
    }
    // X^64 + X^4 + X^3 + X + 1 is irreducible by Rabin's criterion.
    let mut x = 2;
    for i in 1..=64 {
        x = schoolbook(x, x);
        if i == 32 {
            let (mut a, mut b) = ((1u128 << 64) | 0x1b, (x ^ 2) as u128);
            while b != 0 {
                while a.leading_zeros() <= b.leading_zeros() {
                    a ^= b << (b.leading_zeros() - a.leading_zeros());
                }
                (a, b) = (b, a);
            }
            assert_eq!(a, 1);
        }
    }
    assert_eq!(x, 2);
    let (mut c, mut trace) = (1 << 63, 0);
    for _ in 0..64 {
        trace ^= c;
        c = schoolbook(c, c);
    }
    assert_eq!(trace, 1);
    assert_eq!(P % 4, 3);
}

pub(super) fn coins() -> Coins {
    Coins {
        streams: [71, 82].map(Stream::for_test),
        salt: [991; 4],
    }
}

fn feed<F: Element>(batch: &mut Batches<F>, p: &[F], q: &[F]) {
    batch.rows(p.len(), 1, |start, n, left, right| {
        if !left.is_empty() {
            left.copy_from_slice(&p[start..start + n]);
        }
        if !right.is_empty() {
            right.copy_from_slice(&q[start..start + n]);
        }
    });
}

fn sum<F: Element>(it: impl Iterator<Item = F>) -> F {
    it.fold(F::default(), F::add)
}

fn polynomial<F: Element>(p: &[F], q: &[F], k: usize) -> Vec<F> {
    let rows = p.len().div_ceil(k);
    let mut coefficients = vec![F::default(); 2 * k - 1];
    for (i, &x) in p.iter().enumerate() {
        for j in (i % rows..q.len()).step_by(rows) {
            let degree = i / rows + k - 1 - j / rows;
            coefficients[degree] = coefficients[degree].add(x.mul(q[j]));
        }
    }
    coefficients
}

fn eval<F: Element>(v: &[F], k: usize, reverse: bool, r: F) -> Vec<F> {
    let rows = v.len().div_ceil(k);
    (0..rows)
        .map(|i| {
            sum((0..k).map(|a| {
                let d = if reverse { k - 1 - a } else { a };
                (0..d).fold(v.get(i + rows * a).copied().unwrap_or_default(), |x, _| {
                    x.mul(r)
                })
            }))
        })
        .collect()
}

fn value<F: Element>(p: &[F], r: F) -> F {
    sum(p
        .iter()
        .enumerate()
        .map(|(i, &c)| (0..i).fold(c, |t, _| t.mul(r))))
}

fn digest(tag: &[u8], data: &[&[u64]]) -> Hash {
    let mut b = b"sparq-mpc/three-party-checked/1\0".to_vec();
    b.extend(tag);
    b.push(0);
    for words in data {
        b.extend((words.len() as u64).to_le_bytes());
        for w in *words {
            b.extend(w.to_le_bytes());
        }
    }
    let raw = Sha256::digest(b);
    std::array::from_fn(|i| u64::from_le_bytes(raw[8 * i..8 * i + 8].try_into().unwrap()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fixture {
    True,
    False,
    LastMover,
    LatePad,
}

/// Choose off-diagonals after seeing the current error and the entire
/// transcript so far, just as in the supplied folding fixtures.
fn reference<F: Element>(
    mut key: Hash,
    mut p: Vec<F>,
    mut q: Vec<F>,
    mut z: [F; 2],
    fixture: Fixture,
) -> ([Vec<u64>; 2], [Check<F>; 2]) {
    let Coins { mut streams, salt } = coins();
    let (pi, theta) = (
        F::draw(&mut streams[0], 1)[0],
        F::draw(&mut streams[1], 1)[0],
    );
    p.extend([pi, F::default()]);
    q.extend([F::default(), theta]);
    let mut wire = [vec![], vec![]];
    while p.len() > 1 {
        let mut c = polynomial(&p, &q, 2);
        let err = z[0].add(z[1]).sub(c[1]);
        match fixture {
            // Guess the next challenge is one. The centre stays fixed.
            Fixture::LastMover => c[2] = c[2].sub(err),
            // Draft one's correction was sent as a free middle term.
            // Try adding it to the last available message instead.
            Fixture::LatePad if p.len() == 2 => c[0] = c[0].add(pi.mul(theta).sub(err)),
            _ => {}
        }
        let random = F::draw(&mut streams[1], 2);
        let left = [c[0].sub(random[0]), z[0], c[2].sub(random[1])];
        let right = [random[0], z[1], random[1]];
        let sent = [left[0].words(), left[2].words()].concat();
        let d = digest(b"fold", &[&salt, &sent]);
        wire[0].extend(&sent);
        wire[1].extend(d);
        key = digest(b"challenge", &[&key, &d]);
        let mut rng = ChaCha20Rng::from_seed(bytes(key));
        let r = std::iter::repeat_with(|| F::random(&mut rng))
            .find(|r| *r != F::default())
            .unwrap();
        z = [value(&left, r), value(&right, r)];
        p = eval(&p, 2, false, r);
        q = eval(&q, 2, true, r);
    }
    (
        wire,
        std::array::from_fn(|i| Check {
            element: [p[0], q[0]][i],
            claim: z[i],
            challenge: key,
        }),
    )
}

fn trials<F: Element>() {
    let mut rng = Stream::for_test(178);
    for n in [
        0, 1, 2, 3, 4, 9, 12, 17, 29, 30, 31, 32, 43, 62, 85, 129, 254, 521,
    ] {
        let p = F::draw(&mut rng, n);
        let q = F::draw(&mut rng, n);
        let dot = sum((0..n).map(|i| p[i].mul(q[i])));
        let z1 = F::draw(&mut rng, 1)[0];
        for fixture in [
            Fixture::True,
            Fixture::False,
            Fixture::LastMover,
            Fixture::LatePad,
        ] {
            let key = rng.bits(4).try_into().unwrap();
            let valid = fixture == Fixture::True;
            let z = [
                z1,
                if valid {
                    dot.sub(z1)
                } else {
                    dot.sub(z1).add(F::ONE)
                },
            ];
            let (mut messages, expected) = reference(key, p.clone(), q.clone(), z, fixture);
            let schedule = Schedule::new(n, 1, 0);
            if matches!(fixture, Fixture::True | Fixture::False) {
                let mut batch = Batches::prover(schedule, key, coins());
                feed(&mut batch, &p, &q);
                assert_eq!(messages, batch.prove(()).messages);
            }
            assert_eq!(messages.each_ref().map(Vec::len), schedule.lengths());
            let sides = [View::First, View::Second];
            let checks = sides.map(|view| {
                let side = usize::from(view == View::Second);
                let mut random = coins();
                random.streams[1 - side] = Stream::for_test(9999);
                if side == 1 {
                    random.salt = [0; 4];
                }
                let mut batch =
                    Batches::verifier(schedule, key, random, view, &messages[side]).unwrap();
                feed(&mut batch, &p, &q);
                let check = batch.verify((), z[side]);
                assert_eq!(check.element, expected[side].element);
                assert_eq!(check.claim, expected[side].claim);
                assert_eq!(check.challenge, expected[side].challenge);
                check
            });
            for i in 0..2 {
                let mut sent = vec![];
                checks[1 - i].write(&mut sent);
                assert_eq!(checks[i].accepts(&sent), valid, "{n} {fixture:?}");
                for j in 0..8 {
                    sent[j] ^= 1;
                    assert!(!checks[i].accepts(&sent));
                    sent[j] ^= 1;
                }
                if fixture == Fixture::LatePad {
                    // A separate, late pad share has no slot in this protocol.
                    messages[i].extend(F::ONE.words());
                    assert!(
                        Batches::<F>::verifier(schedule, key, coins(), sides[i], &messages[i])
                            .is_err()
                    );
                }
            }
        }
    }
}

#[test]
fn binary_reference_and_false_claims() {
    trials::<Binary>();
}

#[test]
fn prime_reference_and_false_claims() {
    trials::<Prime>();
}

#[test]
fn no_noncanonical_prime_or_trailing_words() {
    let key = [29; 4];
    for words in [
        vec![],
        vec![0; 3],
        vec![0; 5],
        vec![P, 0, 0, 0],
        vec![0, 0, 0, u64::MAX],
    ] {
        assert!(Batches::<Prime>::verifier(
            Schedule::new(0, 1, 0),
            key,
            coins(),
            View::First,
            &words
        )
        .is_err());
    }
}

#[test]
fn binding_changes_with_each_input_and_link_direction() {
    let key = |i: usize| {
        let mut words = [4; 16];
        if i < 16 {
            words[i] += 1;
        }
        binding::<Prime>(
            &words[..4].try_into().unwrap(),
            &words[4..7],
            words[7] as usize,
            &[
                words[8..12].try_into().unwrap(),
                words[12..].try_into().unwrap(),
            ],
        )
    };
    let mut tags = (0..17).map(key).collect::<Vec<_>>();
    tags.push(binding::<Binary>(&[4; 4], &[4; 3], 4, &[[4; 4]; 2]));
    tags.sort_unstable();
    tags.dedup();
    assert_eq!(tags.len(), 18);
    assert_ne!(
        hash(b"link", &[&[8], &[1, 2]]),
        hash(b"link", &[&[8, 1], &[2]])
    );
}

fn batch_trials<F: Element>() {
    let mut rng = Stream::for_test(189);
    for n in [
        0, 1, 2, 7, 15, 31, 32, 33, 63, 64, 65, 101, 4095, 4096, 4097, 8195,
    ] {
        let x = F::draw(&mut rng, n);
        let y = F::draw(&mut rng, n);
        let r = F::draw(&mut rng, 1)[0];
        let expected = sum(x.iter().zip(&y).map(|(&a, &b)| a.mul(b)));
        assert_eq!(F::dot(&x, &y), expected);
        for reverse in [true, false] {
            let mut actual = x.clone();
            if reverse {
                F::fold::<true>(&mut actual, &y, r);
            } else {
                F::fold::<false>(&mut actual, &y, r);
            }
            for ((&a, &b), &v) in x.iter().zip(&y).zip(&actual) {
                assert_eq!(
                    v,
                    if reverse {
                        r.mul(a).add(b)
                    } else {
                        a.add(r.mul(b))
                    }
                );
            }
        }
    }
}

#[test]
fn batch_arithmetic_matches_scalar() {
    batch_trials::<Prime>();
    batch_trials::<Binary>();
    let max = Prime(P - 1, P - 1);
    for n in [31, 32, 33, 129] {
        let data = vec![max; n];
        assert_eq!(Prime::dot(&data, &data), Prime(0, 2 * n as u64));
    }
}

/// Explicit block matrices for a streaming proof. Every fold here
/// materializes the entire statement, including the skipped columns.
struct Expanded<F> {
    key: Hash,
    vectors: [Vec<F>; 2],
    claims: [F; 2],
    masks: Stream,
    wire: [Vec<u64>; 2],
}

impl<F: Element> Expanded<F> {
    fn fold(&mut self, start: usize, n: usize, k: usize, other_block: usize) {
        let width = n.div_ceil(k);
        let stride = self.vectors[0].len() - n + width;
        let [p, q] = self.vectors.each_ref().map(|input| {
            let mut matrix = vec![F::default(); k * stride];
            for (i, &v) in input.iter().enumerate() {
                let at = if i < start {
                    other_block * stride + i
                } else if i < start + n {
                    let j = i - start;
                    (j / width) * stride + start + j % width
                } else {
                    other_block * stride + start + width + (i - start - n)
                };
                matrix[at] = v;
            }
            matrix
        });
        let mut c = polynomial(&p, &q, k);
        assert_eq!(self.claims[0].add(self.claims[1]), c.remove(k - 1));
        let mut masks = F::draw(&mut self.masks, c.len());
        for (x, &mask) in c.iter_mut().zip(&masks) {
            *x = x.sub(mask);
        }
        let words: Vec<_> = c.iter().flat_map(|v| v.words()).collect();
        let d = digest(b"fold", &[&[991; 4], &words]);
        self.wire[0].extend(words);
        self.wire[1].extend(d);
        self.key = digest(b"challenge", &[&self.key, &d]);
        let r = challenge(self.key);
        c.insert(k - 1, self.claims[0]);
        masks.insert(k - 1, self.claims[1]);
        self.claims = [value(&c, r), value(&masks, r)];
        self.vectors = [eval(&p, k, false, r), eval(&q, k, true, r)];
    }

    fn batches(&mut self, mut start: usize, mut size: usize, cap: usize) -> usize {
        while size != 0 {
            let mut n = size.min(cap);
            size -= n;
            while n > 1 {
                self.fold(start, n, 2, 0);
                n = n.div_ceil(2);
            }
            start += 1;
        }
        start
    }
}

struct Panel<F>(usize, [Vec<F>; 2]);

impl<F: Element> Initial<F> for Panel<F> {
    fn crosses(&self) -> Vec<F> {
        let mut c = polynomial(&self.1[0], &self.1[1], self.0);
        c.remove(self.0 - 1);
        c
    }

    fn evaluate(self, r: F, out: &mut Batches<F>) {
        let x = eval(&self.1[0], self.0, false, r);
        let y = eval(&self.1[1], self.0, true, r);
        feed(out, &x, &y);
    }
}

fn batched_trials<F: Element>() {
    let mut rng = Stream::for_test(27);
    for (rows, terms, width, panels, cap) in [
        (0, 1, 3, 1, 8),
        (1, 1, 4, 5, 8),
        (5, 3, 3, 9, 8),
        (7, 5, 7, 19, 16),
        (2, 21, 1, 0, 8),
        (11, 4, 1, 0, 11),
        (17, 3, 2, 27, 7),
        (23, 1, 64, 1, 16),
    ] {
        let n = rows * terms;
        let key = rng.bits(4).try_into().unwrap();
        let dense = [F::draw(&mut rng, n), F::draw(&mut rng, n)];
        let wide = [
            F::draw(&mut rng, width * panels),
            F::draw(&mut rng, width * panels),
        ];
        let Coins { mut streams, .. } = coins();
        let mut vectors =
            std::array::from_fn(|i| [dense[i].as_slice(), wide[i].as_slice()].concat());
        for (i, v) in vectors.iter_mut().enumerate() {
            let mut pads = [F::default(); 2];
            pads[i] = F::draw(&mut streams[i], 1)[0];
            v.extend(pads);
        }
        let total = sum(vectors[0].iter().zip(&vectors[1]).map(|(&a, &b)| a.mul(b)));
        let z = F::draw(&mut rng, 1)[0];
        let claims = [z, total.sub(z)];
        let mut oracle = Expanded {
            key,
            vectors,
            claims,
            masks: streams[1].clone(),
            wire: Default::default(),
        };
        let offset = oracle.batches(0, n, cap);
        if width > 1 {
            oracle.fold(offset, width * panels, width, width - 1);
            oracle.batches(offset, panels, cap);
        }
        while oracle.vectors[0].len() > 1 {
            oracle.fold(0, oracle.vectors[0].len(), 2, 0);
        }

        let schedule = Schedule::with_limit(n, width, panels, cap);
        let fill = |batch: &mut Batches<F>| {
            batch.rows(rows, terms, |start, len, p, q| {
                for (v, data) in [p, q].into_iter().zip(&dense) {
                    if !v.is_empty() {
                        v.copy_from_slice(&data[start * terms..(start + len) * terms]);
                    }
                }
            })
        };
        let mut prover = Batches::prover(schedule, key, coins());
        fill(&mut prover);
        let proof = prover.prove(Panel(width, wide.clone()));
        assert_eq!(proof.messages, oracle.wire);
        assert_eq!(proof.messages.each_ref().map(Vec::len), schedule.lengths());
        for (side, view) in [View::First, View::Second].into_iter().enumerate() {
            let mut v =
                Batches::verifier(schedule, key, coins(), view, &proof.messages[side]).unwrap();
            fill(&mut v);
            let check = v.verify(Panel(width, wide.clone()), claims[side]);
            assert_eq!(check.challenge, oracle.key);
            assert_eq!(check.element, oracle.vectors[side][0]);
            assert_eq!(check.claim, oracle.claims[side]);
        }
    }
    for bits in [1, 2, 3, 6, 11, 12, 13, 14] {
        let v = F::draw(&mut rng, 1 << bits);
        let challenges = F::draw(&mut rng, bits);
        for reverse in [false, true] {
            let expected = challenges
                .iter()
                .fold(v.clone(), |x, &r| eval(&x, 2, reverse, r));
            assert_eq!(batch::project(&v, &challenges, reverse), expected[0]);
        }
    }
}

#[test]
fn streaming_matches_expanded_polynomials() {
    batched_trials::<Binary>();
    batched_trials::<Prime>();
}

#[test]
fn fold_degree_stays_within_both_fields() {
    for n in [
        0,
        1,
        1 << 17,
        1 << 18,
        (1 << 23) - 1,
        1 << 23,
        1 << 24,
        (1 << 26) - 1,
        1 << 26,
        (1 << 26) + 1,
        (1 << 30) - 1,
        1 << 30,
        (1 << 30) + 1,
        usize::MAX / 2,
        usize::MAX,
    ] {
        for w in [0, 1.min(n), n / 2, n.saturating_sub(1), n] {
            let schedule = Schedule::new(n - w, if w == 0 { 1 } else { 64 }, w);
            let degree = 2 + schedule.lengths()[0] / 2;
            assert!((degree as u128) << 110 < u128::from(P) * u128::from(P));
        }
    }
}

fn fused_trials<F: Element>() {
    let mut rng = Stream::for_test(313);
    for n in [4, 12, 28, 4092, 32768, 32772, 65536] {
        let r = F::draw(&mut rng, 1)[0];
        let [p, q] = [F::draw(&mut rng, n + 3), F::draw(&mut rng, n + 3)];
        let mut s = Statement {
            view: View::Prover,
            vectors: [p.clone(), q.clone()],
        };
        let c = polynomial(&p[..n], &q[..n], 2);
        assert_eq!(s.crosses(n), [c[0], c[2]]);
        let low = eval(&p[..n], 2, false, r);
        let high = eval(&q[..n], 2, true, r);
        let expected = polynomial(&low, &high, 2);
        assert_eq!(s.fold_and_cross(n, r), [expected[0], expected[2]]);
        assert_eq!(&s.vectors[0][..n / 2], low);
        assert_eq!(&s.vectors[1][..n / 2], high);
        // A row crossing the batch boundary belongs to the next batch.
        assert_eq!(&s.vectors[0][n..], &p[n..]);
        assert_eq!(&s.vectors[1][n..], &q[n..]);
    }
}

#[test]
fn fused_crosses_match_two_explicit_rounds() {
    fused_trials::<Binary>();
    fused_trials::<Prime>();
}

#[test]
fn binary_slices_agree_with_portable_and_elementwise_products() {
    let mut rng = Stream::for_test(1024);
    for n in [0, 1, 2, 7, 31, 32, 33, 4095, 4096, 4097] {
        let x = Binary::draw(&mut rng, n + 1);
        let y = Binary::draw(&mut rng, n);
        let r = Binary::draw(&mut rng, 1)[0];
        let dot = sum((0..n).map(|i| x[i].mul(y[i])));
        let mut products = x.clone();
        Binary::multiply_assign(&mut products[..n], &y);
        let mut scalar = x.clone();
        field::multiply(&mut scalar[..n], &y);
        assert_eq!(products, scalar);
        assert_eq!(products[n], x[n]);
        for i in 0..n {
            assert_eq!(products[i], x[i].mul(y[i]));
        }
        assert_eq!(field::portable_dot(&x[..n], &y), dot);
        assert_eq!(Binary::dot(&x[..n], &y), dot);
        for reverse in [false, true] {
            let mut portable = x.clone();
            let mut actual = x.clone();
            if reverse {
                field::portable_fold::<true>(&mut portable, &y, r);
                Binary::fold::<true>(&mut actual, &y, r);
            } else {
                field::portable_fold::<false>(&mut portable, &y, r);
                Binary::fold::<false>(&mut actual, &y, r);
            }
            assert_eq!(actual, portable);
            assert_eq!(actual[n], x[n]);
            for i in 0..n {
                assert_eq!(
                    actual[i],
                    if reverse {
                        x[i].mul(r).add(y[i])
                    } else {
                        y[i].mul(r).add(x[i])
                    }
                );
            }
        }
    }
}

#[test]
fn delayed_prime_reductions_include_the_largest_residues() {
    let mut rng = Stream::for_test(6123);
    for n in [0, 1, 2, 7, 31, 32, 33, 53, 63, 64] {
        let weights = Prime::draw(&mut rng, n);
        let values = rng.field(n);
        let data: Vec<_> = weights.into_iter().zip(values).collect();
        for pairs in [data, vec![(Prime(P - 1, P - 1), P - 1); n]] {
            let expected = sum(pairs.iter().map(|&(w, x)| w.scale(x)));
            assert_eq!(Prime::weighted_sum(pairs.into_iter()), expected);
        }
    }
}

#[test]
fn prime_slices_agree_with_scalar_products_including_carries() {
    let mut rng = Stream::for_test(619);
    for n in [
        0, 1, 2, 3, 4, 5, 6, 7, 15, 32, 43, 127, 128, 129, 2047, 2048, 2049, 7831,
    ] {
        let mut x = Prime::draw(&mut rng, n + 1);
        let mut y = Prime::draw(&mut rng, n);
        let max = Prime(P - 1, P - 1);
        let rs = [
            Prime::draw(&mut rng, 1)[0],
            Prime::ONE,
            Prime(P - 1, 0),
            max,
        ];
        for r in rs {
            let dot = sum(x.iter().zip(&y).map(|(&a, &b)| a.mul(b)));
            assert_eq!(field::prime_dot(&x[..n], &y), dot);
            assert_eq!(Prime::dot(&x[..n], &y), dot);
            for reverse in [false, true] {
                let mut actual = x.clone();
                let mut scalar = x.clone();
                if reverse {
                    field::prime_fold::<true>(&mut scalar, &y, r);
                    Prime::fold::<true>(&mut actual, &y, r);
                } else {
                    field::prime_fold::<false>(&mut scalar, &y, r);
                    Prime::fold::<false>(&mut actual, &y, r);
                }
                assert_eq!(actual, scalar);
                assert_eq!(actual[n], x[n]);
                for i in 0..n {
                    let (a, b) = if reverse { (x[i], y[i]) } else { (y[i], x[i]) };
                    let m = u128::from(P);
                    let [c, d] = a.words().map(u128::from);
                    let [u, v] = r.words().map(u128::from);
                    assert_eq!(
                        actual[i],
                        Prime(
                            ((c * u + d * (m - v) + u128::from(b.0)) % m) as u64,
                            ((c * v + d * u + u128::from(b.1)) % m) as u64
                        )
                    );
                }
            }
            x.fill(max);
            y.fill(max);
        }
    }
}

#[test]
fn masked_windows_match_reference_bits_and_portable_on_clipped_edges() {
    let mut random = Stream::for_test(1881);
    for (skip, n) in [
        (0, 128),
        (0, 4),
        (4, 124),
        (56, 20),
        (60, 8),
        (116, 12),
        (124, 4),
    ] {
        for _ in 0..12 {
            let bits = random.bits(8);
            let weights = Binary::draw(&mut random, 4);
            let mut fast = Binary::draw(&mut random, n);
            let mut portable = fast.clone();
            let mut expected = fast.clone();
            for (j, v) in expected.iter_mut().enumerate() {
                let col = skip + j;
                for i in 0..4 {
                    if bits[2 * i + col / 64] >> (col % 64) & 1 != 0 {
                        *v = v.add(weights[i]);
                    }
                }
            }
            Binary::add_rows(&bits, &weights, skip, &mut fast);
            field::window_part(&bits, &weights, skip, &mut portable);
            assert_eq!(fast, expected);
            assert_eq!(portable, expected);
        }
    }
}
