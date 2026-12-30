//! Packed columns. Put bit j in block j % K, column j / K.
//! Each XOR contributes -2 times the product of its shares. The two
//! linear terms stay in amount.rs. A digit and its sign occupy the
//! same position in a separate column. All short groups are zero padded.

use rayon::prelude::*;

use super::super::{
    math::{add, reduce, sub, P},
    plan::share_words,
    proof::{Batches, Element, Initial, Prime, PrimeSum},
    tables::digit,
};

pub(super) const K: usize = 10;
const CENTRE: usize = K - 1;
const ZERO: Prime = Prime(0, 0);
type Coefficients = [Prime; 2 * K - 1];
type Pair<'a> = [&'a [u64]; 2];

#[derive(Default)]
pub(super) struct Digits<'a>(pub(super) Vec<Panel<'a>>);

pub(super) enum Panel<'a> {
    Direct(super::scores::Direct<'a>),
    // weight[bin] * gamma[bit] times (s_j + 2^(M-j) carry_j)
    Dealer {
        weight: Vec<Prime>,
        gamma: Vec<Prime>,
        s: Pair<'a>,
        carry: Pair<'a>,
    },
    // alpha times the integer conversion, beta times the masked sum.
    Side {
        alpha: Vec<Prime>,
        beta: Vec<Prime>,
        bits: usize,
        width: usize,
        yq: Pair<'a>,
        digits: &'a [u64],
        input: Pair<'a>,
        reverse: bool,
    },
}

/// Bits 0..a-1 enter with positive weight, bit a with negative
/// weight and quotient bits do not enter the masked summand.
#[inline]
pub(super) fn signed_y(z: u64, a: usize) -> u64 {
    sub(z & ((1 << a) - 1), z & (1 << a))
}

fn subsets<const N: usize>(values: &[Prime]) -> [Prime; N] {
    let mut table = [ZERO; N];
    for (j, &x) in values.iter().enumerate() {
        for i in 0..1 << j {
            table[i + (1 << j)] = table[i].add(x);
        }
    }
    table
}

/// There are at most seven bytes in an amount. Sum the subset table
/// entries as words and reduce each coordinate once.
#[inline]
fn byte_sum(tables: &[[Prime; 256]], z: u64) -> Prime {
    debug_assert!(tables.len() <= 7);
    let (mut x, mut y) = (0, 0);
    for (table, byte) in tables.iter().zip(z.to_le_bytes()) {
        let v = table[byte as usize];
        x += v.0;
        y += v.1;
    }
    Prime(add(x & P, x >> 61), add(y & P, y >> 61))
}

/// Align the right operand with the left on one off-diagonal.
/// Mask out shifts across a K-bit group boundary.
#[inline]
fn align(right: u64, degree: usize) -> u64 {
    // The last group can extend past the word, so build the mask
    // in a wider integer and truncate it after replicating the bits.
    const LOW: u128 = {
        let (mut x, mut j) = (0, 0);
        while j < 64 {
            x |= 1 << j;
            j += K;
        }
        x
    };
    if degree < CENTRE {
        let shift = CENTRE - degree;
        (right >> shift) & ((LOW * ((1 << (K - shift)) - 1)) as u64)
    } else {
        let shift = degree - CENTRE;
        (right << shift) & !((LOW * ((1 << shift) - 1)) as u64)
    }
}

/// One off-diagonal gets at most two subfield products per
/// component per row. Reduce once per 32 rows.
fn sum_rows(n: usize, f: impl Fn(usize, &mut [PrimeSum; 2 * K - 1]) + Sync) -> Coefficients {
    (0..n.div_ceil(4096))
        .into_par_iter()
        .map(|chunk| {
            let mut c = [ZERO; 2 * K - 1];
            let end = n.min((chunk + 1) * 4096);
            for start in (chunk * 4096..end).step_by(32) {
                let mut sums = [PrimeSum::default(); 2 * K - 1];
                for i in start..(start + 32).min(end) {
                    f(i, &mut sums);
                }
                for (x, sum) in c.iter_mut().zip(sums) {
                    *x = x.add(sum.finish());
                }
            }
            c
        })
        .reduce(
            || [ZERO; 2 * K - 1],
            |mut x, y| {
                for (a, b) in x.iter_mut().zip(y) {
                    *a = a.add(b);
                }
                x
            },
        )
}

/// Convolve six subfield terms sharing one public column weight.
/// At most six products per row per diagonal, so accumulate eight
/// rows as integers (48 products fit in u128), then reduce.
fn direct_coefficients(
    n: usize,
    weight: Prime,
    reverse: bool,
    row: impl Fn(usize) -> [[u64; 6]; 2] + Sync,
) -> Coefficients {
    let sums = (0..n.div_ceil(4096))
        .into_par_iter()
        .map(|j| {
            let mut sums = [0; 11];
            let end = n.min(4096 * (j + 1));
            for start in (4096 * j..end).step_by(8) {
                let mut group = [0u128; 11];
                for i in start..end.min(start + 8) {
                    let [x, y] = row(i);
                    for (g, &a) in x.iter().enumerate() {
                        for (h, &b) in y.iter().enumerate() {
                            if g != h {
                                group[g + 5 - h] += u128::from(a) * u128::from(b);
                            }
                        }
                    }
                }
                for (s, x) in sums.iter_mut().zip(group) {
                    *s = add(*s, reduce(x));
                }
            }
            sums
        })
        .reduce(
            || [0; 11],
            |mut a, b| {
                for (x, y) in a.iter_mut().zip(b) {
                    *x = add(*x, y);
                }
                a
            },
        );
    let mut c = [ZERO; 2 * K - 1];
    for (j, x) in sums.into_iter().enumerate() {
        c[CENTRE + j - 5] = weight.scale(x);
    }
    if reverse {
        c.reverse();
    }
    c
}

fn direct_value(values: [u64; 6], powers: &[Prime; K]) -> Prime {
    Prime::weighted_sum(powers.iter().copied().zip(values))
}

impl Panel<'_> {
    fn coefficients(&self) -> Coefficients {
        match self {
            Self::Direct(col) => direct_coefficients(col.n, col.weight, col.reverse, |i| {
                [col.dealer(i), col.peer(i)]
            }),
            Self::Dealer {
                weight,
                gamma,
                s,
                carry,
            } => {
                let a = gamma.len();
                let carries: Vec<_> = gamma
                    .iter()
                    .enumerate()
                    .map(|(j, &g)| g.scale(1 << (a + 1 - j)))
                    .collect();
                let tables = [gamma, &carries]
                    .map(|base| base.chunks(8).map(subsets::<256>).collect::<Vec<_>>());
                sum_rows(weight.len(), |i, c| {
                    let w = weight[i].scale(P - 2);
                    let [a, b] = s.map(|v| v[i]);
                    let [u, v] = carry.map(|v| v[i]);
                    for (d, x) in c.iter_mut().enumerate() {
                        if d == CENTRE {
                            continue;
                        }
                        let bits = byte_sum(&tables[0], a & align(b, d));
                        let carries = byte_sum(&tables[1], u & align(v, d));
                        x.product(w, bits.add(carries));
                    }
                })
            }
            Self::Side {
                alpha,
                beta,
                bits: a,
                yq,
                digits,
                input,
                reverse,
                ..
            } => {
                let words = share_words(*a);
                let mut c = sum_rows(alpha.len(), |i, c| {
                    let t = input[0][i] ^ input[1][i];
                    let shares = &digits[i * words..][..words];
                    // Every shifted share is below 2^M and a <= 53.
                    // Even the sum of their absolute values fits in i64.
                    let mut sums = [0i64; 2 * K - 1];
                    let mut at = 0;
                    for start in (0..*a).step_by(K) {
                        let len = K.min(a - start);
                        // Reversed signs give degree j + (K-1-k). For a
                        // short final column the absent signs are zero.
                        let negative: [i64; K] =
                            std::array::from_fn(|k| -((t >> (start + CENTRE - k)) as i64 & 1));
                        let present: [i64; K] =
                            std::array::from_fn(|k| -i64::from(CENTRE - k < len));
                        for j in 0..len {
                            let width = a + 1 - start - j;
                            let v = (digit(shares, at, width) << (start + j)) as i64;
                            at += width;
                            for k in 0..K {
                                let signed = (v ^ negative[k]) - negative[k];
                                sums[j + k] += signed & present[k];
                            }
                        }
                    }
                    for (d, x) in c.iter_mut().enumerate() {
                        if d == CENTRE {
                            continue;
                        }
                        let z = yq[0][i] & align(yq[1][i], d);
                        let sum = sums[d];
                        let coeff = if sum < 0 {
                            sub(0, sum.unsigned_abs())
                        } else {
                            sum as u64
                        };
                        let y = signed_y(z, *a);
                        x.add(alpha[i], add(coeff, z + z));
                        x.add(beta[i], sub(0, add(y, y)));
                    }
                });
                if *reverse {
                    c.reverse();
                }
                c
            }
        }
    }

    fn evaluate(self, r: Prime, out: &mut Batches<Prime>) {
        let mut powers = [Prime::ONE; K];
        for j in 1..K {
            powers[j] = powers[j - 1].mul(r);
        }
        let mut backwards = powers;
        backwards.reverse();
        match self {
            Self::Direct(col) => {
                if col.reverse {
                    std::mem::swap(&mut powers, &mut backwards);
                }
                let weighted = backwards.map(|p| p.mul(col.weight));
                emit(
                    out,
                    col.n,
                    1,
                    col.reverse,
                    |i, x| x[0] = direct_value(col.dealer(i), &powers),
                    |i, y| y[0] = direct_value(col.peer(i), &weighted),
                );
            }
            Self::Dealer {
                weight,
                gamma,
                s,
                carry,
            } => {
                let a = gamma.len();
                let groups = a.div_ceil(K);
                let right = subsets::<{ 1 << K }>(&backwards);
                let mut left = Vec::with_capacity(2 * groups);
                for carry in [false, true] {
                    let factors: Vec<_> = gamma
                        .iter()
                        .enumerate()
                        .map(|(j, &g)| {
                            let x = g.mul(powers[j % K]);
                            if carry {
                                x.scale(1 << (a + 1 - j))
                            } else {
                                x
                            }
                        })
                        .collect();
                    left.extend(factors.chunks(K).map(subsets::<{ 1 << K }>));
                }
                emit(
                    out,
                    weight.len(),
                    2 * groups,
                    false,
                    |i, row| {
                        let w = weight[i].scale(P - 2);
                        for (j, (x, table)) in row.iter_mut().zip(&left).enumerate() {
                            let z = if j < groups { s[0][i] } else { carry[0][i] };
                            *x = w.mul(table[group(z, j % groups)]);
                        }
                    },
                    |i, row| {
                        for (j, x) in row.iter_mut().enumerate() {
                            let z = if j < groups { s[1][i] } else { carry[1][i] };
                            *x = right[group(z, j % groups)];
                        }
                    },
                );
            }
            Self::Side {
                alpha,
                beta,
                bits: a,
                width,
                yq,
                digits,
                input,
                reverse,
            } => {
                if reverse {
                    std::mem::swap(&mut powers, &mut backwards);
                }
                let words = share_words(a);
                let groups = width.div_ceil(K);
                let right = subsets::<{ 1 << K }>(&backwards);
                let weights: Vec<_> = (0..width).map(|j| powers[j % K].scale(2 << j)).collect();
                let signed: Vec<_> = weights
                    .iter()
                    .enumerate()
                    .map(|(j, &w)| match j.cmp(&a) {
                        std::cmp::Ordering::Less => w,
                        std::cmp::Ordering::Equal => ZERO.sub(w),
                        std::cmp::Ordering::Greater => ZERO,
                    })
                    .collect();
                let [all, low] = [weights, signed]
                    .map(|v| v.chunks(K).map(subsets::<{ 1 << K }>).collect::<Vec<_>>());
                emit(
                    out,
                    alpha.len(),
                    groups + a.div_ceil(K),
                    reverse,
                    |i, row| {
                        let (bits, terms) = row.split_at_mut(groups);
                        let difference = alpha[i].sub(beta[i]);
                        for (j, x) in bits.iter_mut().enumerate() {
                            let z = group(yq[0][i], j);
                            *x = match j.cmp(&(a / K)) {
                                std::cmp::Ordering::Less => difference.mul(all[j][z]),
                                std::cmp::Ordering::Equal => {
                                    alpha[i].mul(all[j][z]).sub(beta[i].mul(low[j][z]))
                                }
                                std::cmp::Ordering::Greater => alpha[i].mul(all[j][z]),
                            };
                        }
                        let shares = &digits[i * words..][..words];
                        let mut at = 0;
                        for (j, x) in terms.iter_mut().enumerate() {
                            *x = Prime::weighted_sum(
                                powers.iter().take(a - j * K).enumerate().map(|(k, &p)| {
                                    let bit = j * K + k;
                                    let w = a + 1 - bit;
                                    let value = digit(shares, at, w) << bit;
                                    at += w;
                                    (p, value)
                                }),
                            );
                        }
                    },
                    |i, row| {
                        let (bits, terms) = row.split_at_mut(groups);
                        for (j, x) in bits.iter_mut().enumerate() {
                            *x = right[group(yq[1][i], j)];
                        }
                        let t = input[0][i] ^ input[1][i];
                        for (j, x) in terms.iter_mut().enumerate() {
                            let negative = right[group(t, j)];
                            let ones = right[(1 << (a - j * K).min(K)) - 1];
                            *x = alpha[i].mul(ones.sub(negative.add(negative)));
                        }
                    },
                );
            }
        }
    }
}

#[inline]
fn group(z: u64, j: usize) -> usize {
    (z >> (j * K)) as usize & ((1 << K) - 1)
}

/// A verifier receives only the emitter for its own columns.
fn emit(
    out: &mut Batches<Prime>,
    n: usize,
    k: usize,
    reverse: bool,
    left: impl Fn(usize, &mut [Prime]) + Sync,
    right: impl Fn(usize, &mut [Prime]) + Sync,
) {
    out.rows(n, k, |start, _, p, q| {
        let (x, y) = if reverse { (q, p) } else { (p, q) };
        x.par_chunks_exact_mut(k)
            .with_min_len(512)
            .enumerate()
            .for_each(|(i, row)| left(start + i, row));
        y.par_chunks_exact_mut(k)
            .with_min_len(512)
            .enumerate()
            .for_each(|(i, row)| right(start + i, row));
    });
}

impl Initial<Prime> for Digits<'_> {
    fn crosses(&self) -> Vec<Prime> {
        let mut c = vec![ZERO; 2 * K - 1];
        for panel in &self.0 {
            for (x, y) in c.iter_mut().zip(panel.coefficients()) {
                *x = x.add(y);
            }
        }
        c.remove(CENTRE);
        c
    }
    fn evaluate(self, r: Prime, out: &mut Batches<Prime>) {
        for panel in self.0 {
            panel.evaluate(r, out);
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::three_party::{math::Stream, proof::batch_values};

    // One explicit column for each group, in bin-major order.
    type Column = [[Prime; K]; 2];
    pub(in super::super) fn check(panel: Panel<'_>, columns: Vec<Column>, r: Prime) {
        let mut c = [ZERO; 2 * K - 1];
        let mut expected: [Vec<_>; 2] = Default::default();
        for [p, q] in columns {
            for (j, &x) in p.iter().enumerate() {
                for (h, &y) in q.iter().enumerate() {
                    c[CENTRE + j - h] = c[CENTRE + j - h].add(x.mul(y));
                }
            }
            expected[0].push(p.into_iter().rev().fold(ZERO, |x, y| x.mul(r).add(y)));
            expected[1].push(q.into_iter().fold(ZERO, |x, y| x.mul(r).add(y)));
        }
        let mut expected_c = c.to_vec();
        expected_c.remove(CENTRE);
        let panels = Digits(vec![panel]);
        assert_eq!(panels.crosses(), expected_c);
        assert_eq!(batch_values(panels, r), expected);
    }

    fn bits(rng: &mut Stream, n: usize, a: usize) -> [Vec<u64>; 2] {
        std::array::from_fn(|_| rng.bits(n).iter().map(|x| x & ((1 << a) - 1)).collect())
    }

    #[test]
    fn grouped_digits_match_explicit_bits_and_cut_shares() {
        let mut rng = Stream::for_test(45678);
        for a in 1usize..=53 {
            let n = [1, 2, 7, 31, 32, 33, 79][a % 7];
            let width = a + 1 + (a + 1).next_power_of_two().ilog2() as usize;
            let [s, carry, t, yq] = [a, a, a, width].map(|b| bits(&mut rng, n, b));
            let words = share_words(a);
            let digits = rng.bits(words * n);
            let alpha = Prime::draw(&mut rng, n);
            let beta = Prime::draw(&mut rng, n);
            let gamma = Prime::draw(&mut rng, a);
            let r = Prime::draw(&mut rng, 1)[0];
            let mut columns = vec![];
            for (i, w) in alpha.iter().enumerate() {
                for (part, pair) in [&s, &carry].into_iter().enumerate() {
                    for start in (0..a).step_by(K) {
                        let mut col = [[ZERO; K]; 2];
                        for j in start..a.min(start + K) {
                            let weight = w.mul(gamma[j]).scale(1 << (part * (a + 1 - j)));
                            col[0][j % K] = weight.scale(sub(0, 2 * (pair[0][i] >> j & 1)));
                            col[1][j % K] = Prime(pair[1][i] >> j & 1, 0);
                        }
                        columns.push(col);
                    }
                }
            }
            check(
                Panel::Dealer {
                    weight: alpha.clone(),
                    gamma,
                    s: s.each_ref().map(Vec::as_slice),
                    carry: carry.each_ref().map(Vec::as_slice),
                },
                columns,
                r,
            );
            for reverse in [true, false] {
                let mut columns = vec![];
                for i in 0..n {
                    let mut local = [ZERO; 2];
                    for start in (0..width).step_by(K) {
                        let mut col = [[ZERO; K]; 2];
                        for j in start..width.min(start + K) {
                            let b = if j < a {
                                beta[i]
                            } else if j == a {
                                ZERO.sub(beta[i])
                            } else {
                                ZERO
                            };
                            let weight = b.sub(alpha[i]).scale(1 << j);
                            col[0][j % K] = weight.scale(sub(0, 2 * (yq[0][i] >> j & 1)));
                            col[1][j % K] = Prime(yq[1][i] >> j & 1, 0);
                            for (z, v) in local.iter_mut().zip(&yq) {
                                *z = z.sub(weight.scale(v[i] >> j & 1));
                            }
                        }
                        if reverse {
                            col.reverse();
                        }
                        columns.push(col);
                    }
                    for (x, v) in local.iter().zip(&yq) {
                        assert_eq!(
                            *x,
                            alpha[i].scale(v[i]).sub(beta[i].scale(signed_y(v[i], a)))
                        );
                    }
                    let mut at = 0;
                    for start in (0..a).step_by(K) {
                        let mut col = [[ZERO; K]; 2];
                        for j in start..a.min(start + K) {
                            let mut v = 0;
                            for k in 0..a + 1 - j {
                                v |= ((digits[words * i + at / 64] >> (at % 64)) & 1) << k;
                                at += 1;
                            }
                            let sign = (t[0][i] ^ t[1][i]) >> j & 1;
                            col[0][j % K] = Prime(v << j, 0);
                            col[1][j % K] = alpha[i].scale(sub(1, 2 * sign));
                        }
                        if reverse {
                            col.reverse();
                        }
                        columns.push(col);
                    }
                }
                check(
                    Panel::Side {
                        alpha: alpha.clone(),
                        beta: beta.clone(),
                        bits: a,
                        width,
                        yq: yq.each_ref().map(Vec::as_slice),
                        digits: &digits,
                        input: t.each_ref().map(Vec::as_slice),
                        reverse,
                    },
                    columns,
                    r,
                );
            }
        }
    }
}
