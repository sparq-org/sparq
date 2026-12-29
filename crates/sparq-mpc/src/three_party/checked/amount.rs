//! Pair amounts. The integer conversion uses M = a + 1 bits. Store
//! y and q together as X + 2^M popcount(t). The high b bits are q.
//! No computed value is rejected on the way to the proof.

use rayon::prelude::*;

use super::super::{
    math::{add, mul, sub},
    party::Field,
    plan::share_words,
    proof::{Binary, Element, Prime},
    tables::{digit, select, share_digits},
};
use super::digits::{signed_y, Digits, Panel, K};
use super::lookup::Lookup;
use super::relation::Build;
use super::wire::{next, prev, rows, Board, Codec, Col, Hidden, Range, Tape};

pub(super) struct Amount {
    bits: usize,
    pub(super) input: Hidden,
    pub(super) s: [Col; 2],
    carry: [Col; 2],
    digits: [Col; 2],
    pub(super) rho: [Col; 2],
    pub(super) mu: [Col; 2],
    rho_product: [Col; 2],
    pub(super) km: [Col; 2],
    pub(super) mv: Vec<[Col; 2]>,
    pub(super) kmv: Vec<[Col; 2]>,
    conversion: Option<[Conversion; 2]>,
    pub(super) masked: Option<[Col; 2]>,
}

struct Conversion {
    // The top bit padded with rho, sent to the other side.
    u: Col,
    // Low M bits and b quotient bits together, split between
    // dealer and other side by XOR. Only the latter share travels.
    yq: [Col; 2],
}

fn full(t: &Tape, [x, y]: [Col; 2], i: usize) -> u64 {
    add(t.at(x, i), t.at(y, i))
}

fn quotient_bits(bits: usize) -> usize {
    usize::BITS as usize - bits.leading_zeros() as usize
}

/// Each negative term gets a full modulus, giving the offset o(t).
/// Every digit is cut to M-j bits by digit(), even on a bad message.
fn converted(first: bool, t: u64, digits: &[u64], a: usize) -> u64 {
    let m = 1 << (a + 1);
    let mut z = if first { t } else { 0 };
    let mut at = 0;
    for j in 0..a {
        let width = a + 1 - j;
        let term = digit(digits, at, width) << j;
        z += if t >> j & 1 == 0 { term } else { m - term };
        at += width;
    }
    z
}

impl Amount {
    pub(super) fn start(
        board: &mut Board,
        l: &Lookup,
        bits: usize,
        mine: &[u64],
        values: &Field,
        columns: usize,
    ) -> Self {
        let r = l.r;
        let (d, [f, second]) = (r.dealer, r.sides());
        let (input, amount) = Hidden::start(board, r, "amount.side", Codec::Bits(bits), mine);
        let s = r.split(board, "amount.s", Codec::Bits(bits), true, |_, i| amount[i]);
        let words = share_words(bits);
        let random = board.draw(d, second, words * r.n, Codec::Bits(64));
        let sent = board.send("amount.digits", [d, f], words * r.n, Codec::Bits(64), |t| {
            let mut digits = t.read(random).to_vec();
            digits
                .par_chunks_mut(words)
                .with_min_len(512)
                .enumerate()
                .for_each(|(i, out)| {
                    share_digits(out, t.at(s[0], i) ^ t.at(s[1], i), bits);
                    let padding = words * 64 - bits * (bits + 3) / 2;
                    out[words - 1] &= u64::MAX >> padding;
                });
            digits
        });
        let digits = [sent, random];
        let carry = r.split(board, "amount.carry", Codec::Bits(bits), true, |t, i| {
            let [x, y] = digits.map(|col| &t.read(col)[i * words..][..words]);
            let mut carry = 0;
            let mut at = 0;
            for j in 0..bits {
                let w = bits + 1 - j;
                carry |= ((digit(x, at, w) + digit(y, at, w)) >> w) << j;
                at += w;
            }
            carry
        });
        let rho = r.sides().map(|a| board.draw(d, a, r.n, Codec::Bits(1)));
        let mu = r.sides().map(|a| board.draw(d, a, r.n, Codec::Field));
        let rho_product = r.split(board, "amount.rho-product", Codec::Field, false, |t, i| {
            t.at(rho[0], i) & t.at(rho[1], i)
        });
        let k = l.k.expect("match");
        let km = r.split(board, "amount.kappa-mu", Codec::Field, false, |t, i| {
            mul(full(t, k, i), full(t, mu, i))
        });
        let bins = mine.len();
        let mut products = |name, pair| {
            (0..columns)
                .map(|column| {
                    r.split(board, name, Codec::Field, false, |t, i| {
                        let j = column * bins + r.start + i;
                        mul(full(t, pair, i), add(values.a[j], values.b[j]))
                    })
                })
                .collect()
        };
        let mv = products("amount.mu-v", mu);
        let kmv = products("amount.kappa-mu-v", km);
        Self {
            bits,
            input,
            s,
            carry,
            digits,
            rho,
            mu,
            rho_product,
            km,
            mv,
            kmv,
            conversion: None,
            masked: None,
        }
    }

    pub(super) fn convert(&mut self, board: &mut Board, r: Range) {
        let a = self.bits;
        let words = share_words(a);
        let width = a + 1 + quotient_bits(a);
        let sides = r.sides();
        self.conversion = Some([0, 1].map(|side| {
            let [from, to] = [sides[side], sides[1 - side]];
            let pad = board.draw(from, r.dealer, r.n, Codec::Bits(width));
            let share = board.extra("amount.yq", [from, to], r.n, Codec::Bits(width), |t| {
                let digits = t.read(self.digits[side]);
                rows(r.n, |i| {
                    let x = self.input.xor(t, i);
                    let yq = converted(side == 0, x, &digits[i * words..][..words], a);
                    yq ^ t.at(pad, i)
                })
            });
            let u = board.send("amount.u", [from, to], r.n, Codec::Bits(1), |t| {
                rows(r.n, |i| {
                    ((t.at(pad, i) ^ t.at(share, i)) >> a & 1) ^ t.at(self.rho[side], i)
                })
            });
            Conversion {
                u,
                yq: [pad, share],
            }
        }));
    }

    pub(super) fn mask(&mut self, board: &mut Board, r: Range) {
        let conversions = self.conversion.as_ref().expect("converted");
        let sides = r.sides();
        let m = 2 << self.bits;
        self.masked = Some([0, 1].map(|side| {
            board.send(
                "amount.alpha",
                [sides[side], sides[1 - side]],
                r.n,
                Codec::Field,
                |t| {
                    rows(r.n, |i| {
                        let [x, z] = conversions[side].yq;
                        let y = (t.at(x, i) ^ t.at(z, i)) & (m - 1);
                        let u = t.at(conversions[side].u, i);
                        let w = t.at(conversions[1 - side].u, i);
                        let own = select(u, 0, t.at(self.rho[side], i));
                        let mut product = select(u ^ w, 0, t.at(self.rho_product[side], i));
                        if w == 1 {
                            product = add(product, own);
                            if side == 0 {
                                product = add(product, u);
                            }
                        }
                        let wrap = sub(y >> self.bits, product);
                        add(sub(y, mul(m, wrap)), t.at(self.mu[side], i))
                    })
                },
            )
        }));
    }

    #[inline]
    pub(super) fn public(&self, t: &Tape, i: usize) -> u64 {
        full(t, self.masked.expect("masked"), i)
    }

    /// u XOR y'' = y' XOR rho at the high bit of y.
    pub(super) fn binary(&self, ctx: &mut Build<Binary>, r: Range) {
        let (c, t) = (ctx.access.c, ctx.access.t);
        if c == r.dealer {
            return;
        }
        let side = r.index(c);
        let other = r.sides()[1 - side];
        let conversion = &self.conversion.as_ref().unwrap()[side];
        let alpha = ctx.weights(r.n);
        ctx.rows(r.n, 0, |i, row| {
            let [x, y] = conversion.yq.map(|v| t.at(v, i) >> self.bits & 1);
            if x != t.at(self.rho[side], i) {
                row.local(r.dealer, alpha[i]);
            }
            if y != t.at(conversion.u, i) {
                row.local(other, alpha[i]);
            }
        });
    }

    /// Digit carry equations. A field-valued carry would not enforce
    /// the integer equation, so both s and carry enter as XOR bits.
    fn dealer<'t>(
        &self,
        ctx: &mut Build<'t, Prime>,
        panels: &mut Digits<'t>,
        r: Range,
        k: [Col; 2],
    ) {
        let access = ctx.access;
        let t = access.t;
        let [f, s] = r.sides();
        let words = share_words(self.bits);
        let weight = ctx.draw(r.n);
        let gamma = ctx.draw(self.bits);
        // For bit j use w_i gamma_j times
        //   digit_1 + digit_2 - s_j - 2^(M-j) carry_j.
        // In each XOR, -x-y is local and -2xy goes on the left.
        ctx.wide += r.n * 2 * self.bits.div_ceil(K);
        let part = usize::from(access.id == s);
        ctx.rows(r.n, 0, |i, row| {
            let shares = &t.read(self.digits[part])[i * words..][..words];
            let (mask, carry) = (t.at(self.s[part], i), t.at(self.carry[part], i));
            let mut at = 0;
            let sum = Prime::weighted_sum(gamma.iter().enumerate().map(|(j, &g)| {
                let width = self.bits + 1 - j;
                let local = (mask >> j & 1) + ((carry >> j & 1) << width);
                let v = sub(digit(shares, at, width), local);
                at += width;
                (g, v)
            }));
            row.local([f, s][part], weight[i].mul(sum));
        });
        if !ctx.count {
            panels.0.push(Panel::Dealer {
                weight,
                gamma,
                s: self.s.map(|col| t.read(col)),
                carry: self.carry.map(|col| t.read(col)),
            });
        }
        // rho1 rho2 is a single cross term.
        let beta = ctx.weights(r.n);
        ctx.rows(r.n, 1, |i, row| {
            row.cross(
                f,
                beta[i].bit(t.at(self.rho[0], i)),
                Prime(t.at(self.rho[1], i), 0),
            );
            for (peer, col) in [f, s].into_iter().zip(self.rho_product) {
                row.local(peer, beta[i].scale(t.at(col, i)));
            }
        });
        check_products(ctx, r, [(self.km, k)], |part, i| t.at(self.mu[part], i));
    }

    pub(super) fn prime<'t>(
        &self,
        ctx: &mut Build<'t, Prime>,
        panels: &mut Digits<'t>,
        l: &Lookup,
    ) {
        let r = l.r;
        let d = r.dealer;
        let c = ctx.access.c;
        if c == d {
            self.dealer(ctx, panels, r, l.k.unwrap());
            return;
        }
        let t = ctx.access.t;
        let side = r.index(c);
        let a = self.bits;
        let m = 2 << a;
        let width = a + 1 + quotient_bits(a);
        let conversions = self.conversion.as_ref().unwrap();
        let yq = conversions[side].yq;
        let alpha = ctx.weights(r.n);
        let beta = ctx.weights(r.n);
        // X + 2^M o(t) = y + 2^M q. The very same y also enters
        // the masked summand with its high bit subtracted. Pack the
        // two XOR shares and the signed digit products separately.
        ctx.wide += r.n * (width.div_ceil(K) + a.div_ceil(K));
        // alpha_i + mu_i. The two parties know opposite halves
        // of the expression for m1*m2. In the peer's two coefficients,
        // select(u,0,w) = w*(1-2u) and select(u^w,0,1) = 1-2*(u^w).
        ctx.halves(r.n, d, |i, part, claim| {
            let y = beta[i];
            let local = |offset, masked| {
                let z = t.at(yq[part], i);
                Prime::weighted_sum(
                    [(alpha[i], sub(z, offset)), (y, sub(masked, signed_y(z, a)))].into_iter(),
                )
            };
            if part == 0 {
                let x = Prime(t.at(self.rho[side], i), 0);
                let z = Prime(t.at(self.rho_product[side], i), 0);
                let rhs = if claim {
                    local(0, sub(0, t.at(self.mu[side], i)))
                } else {
                    Prime::default()
                };
                ([x, z], rhs)
            } else {
                let u = t.at(conversions[side].u, i);
                let w = t.at(conversions[1 - side].u, i);
                let product = y.scale(m);
                let mut rhs = Prime::default();
                if claim {
                    let input = self.input.xor(t, i);
                    let offset =
                        m * u64::from(input.count_ones()) + if side == 0 { input } else { 0 };
                    let constant = if side == 0 { m * (u & w) } else { 0 };
                    rhs = local(offset, sub(t.at(self.masked.unwrap()[side], i), constant));
                }
                ([product.signed(u).bit(w), product.signed(u ^ w)], rhs)
            }
        });
        if !ctx.count {
            panels.0.push(Panel::Side {
                alpha,
                beta,
                bits: a,
                width,
                yq: yq.map(|col| t.read(col)),
                digits: t.read(self.digits[side]),
                input: self.input.sent.map(|col| t.read(col)),
                reverse: d == prev(c),
            });
        }
    }
}

/// Check dealer products with a common right factor. The left
/// factors may themselves be the shares sent in earlier equations.
/// Keep independent weights for every product, including its message.
pub(super) fn check_products<const N: usize>(
    ctx: &mut Build<Prime>,
    r: Range,
    products: [([Col; 2], [Col; 2]); N],
    right: impl Fn(usize, usize) -> u64 + Sync,
) {
    let t = ctx.access.t;
    let weights = products.map(|_| ctx.weights(r.n));
    ctx.halves(r.n, next(r.dealer), |i, part, claim| {
        let factors =
            std::array::from_fn::<_, N, _>(|j| (weights[j][i], t.at(products[j].1[part], i)));
        let sent = claim.then(|| products.map(|(sent, _)| t.at(sent[part], i)));
        super::relation::products(part, factors, right(part, i), sent)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::three_party::math::Stream;

    #[test]
    fn offset_covers_every_width_and_untrusted_digits() {
        let mut random = Stream::for_test(157);
        for a in 1..=53 {
            let bits = a + 1 + quotient_bits(a);
            assert!(bits <= 60);
            for _ in 0..64 {
                let words = random.bits(share_words(a));
                let input = random.bits(1)[0] & ((1 << a) - 1);
                for first in [true, false] {
                    let mut x = if first { input as i128 } else { 0 };
                    let mut at = 0;
                    for j in 0..a {
                        let mut digit = 0i128;
                        for b in 0..=a - j {
                            digit |= i128::from(words[at / 64] >> (at % 64) & 1) << b;
                            at += 1;
                        }
                        x += if input >> j & 1 == 0 {
                            digit << j
                        } else {
                            -(digit << j)
                        };
                    }
                    let z = converted(first, input, &words, a);
                    assert_eq!(
                        i128::from(z),
                        x + (i128::from(input.count_ones()) << (a + 1))
                    );
                    assert!(z < 1 << bits);
                    assert!(z >> (a + 1) <= a as u64);
                }
            }
        }
        assert_eq!(54 + 1 + quotient_bits(54), 61);
    }
}
