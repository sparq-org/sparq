//! Lexical value reads. The parser consumes the same bytes used in the
//! signed frame. A supported read cannot use an issuer-supplied parse result.
use crate::{
    circuit::{pow2, Circuit, ONE, W, ZERO},
    term::{Opening, Text},
};
use sparq_zk::Fr;

pub(crate) fn bias() -> Fr {
    pow2(240) + pow2(239)
}

fn digit(c: &Circuit, b: W, enabled: W) -> W {
    let d = c.mul(enabled, c.linear(&[(ONE, b)], -Fr::from(48)));
    c.range(d, 4);
    c.range(c.linear(&[(-ONE, d)], Fr::from(9)), 4);
    d
}

/// Exact signed decimal with at most eighteen fractional digits.
fn number(c: &Circuit, t: &Text, numeric: W, decimal: W) -> Result<W, Error> {
    let minus = c.is(t.bytes[0], 45);
    let sign = c.or(minus, c.is(t.bytes[0], 43));
    let mut dotted = c.zero();
    let mut digits = c.zero();
    let mut magnitude = c.zero();
    let mut fraction = c.zero();
    for i in 0..t.bytes.len().min(36) {
        let b = t.bytes[i];
        let dot = c.mul(numeric, c.is(b, 46));
        c.forbid(dot, dotted);
        c.forbid(dot, c.not(decimal));
        let mut live = c.mul(numeric, t.live[i]);
        if i == 0 {
            live = c.mul(live, c.not(sign));
        }
        let take = c.sub(live, dot);
        let d = digit(c, b, take);
        digits = c.or(digits, take);
        fraction = c.add(fraction, c.mul(dotted, take));
        dotted = c.add(dotted, dot);
        magnitude = c.add(
            c.select(
                take,
                c.linear(&[(Fr::from(10), magnitude)], ZERO),
                magnitude,
            ),
            d,
        );
    }
    c.implies(numeric, digits, c.one());
    if c.val(fraction) > Fr::from(18) {
        return Err(Error::Capacity("ACIR decimal fractional digits".into()));
    }
    c.range(c.linear(&[(-ONE, fraction)], Fr::from(18)), 5);
    let scale = c.linear(
        &(0..=18)
            .map(|i| (Fr::from(10u64.pow(18 - i)), c.is(fraction, i)))
            .collect::<Vec<_>>(),
        ZERO,
    );
    let n = c.mul(magnitude, scale);
    Ok(c.select(
        minus,
        c.linear(&[(-ONE, n)], bias()),
        c.linear(&[(ONE, n)], bias()),
    ))
}

fn div(c: &Circuit, x: W, n: u32) -> (W, W) {
    let q = c.input(c.word(x) / (n as u128));
    c.range(q, 16);
    let r = c.linear(&[(ONE, x), (-Fr::from(n), q)], ZERO);
    c.range(r, 10);
    c.range(c.linear(&[(-ONE, r)], Fr::from(n - 1)), 10);
    (q, r)
}

fn calendar(c: &Circuit, t: &Text, date: W, time: W) -> W {
    let enabled = c.add(date, time);
    c.implies(date, t.len, c.constant(10));
    c.implies(time, t.len, c.constant(20));
    for (i, ch) in [
        (4, b'-'),
        (7, b'-'),
        (10, b'T'),
        (13, b':'),
        (16, b':'),
        (19, b'Z'),
    ] {
        c.implies(
            if i < 10 { enabled } else { time },
            t.bytes[i],
            c.constant(ch),
        );
    }
    let pair = |i: usize| {
        let f = if i < 10 { enabled } else { time };
        c.linear(
            &[
                (Fr::from(10), digit(c, t.bytes[i], f)),
                (ONE, digit(c, t.bytes[i + 1], f)),
            ],
            ZERO,
        )
    };
    let year = c.linear(&[(Fr::from(100), pair(0)), (ONE, pair(2))], ZERO);
    let month = pair(5);
    let day = pair(8);
    c.forbid(enabled, c.is(year, 0));
    let leap = c.mul(
        c.is(div(c, year, 4).1, 0),
        c.or(
            c.not(c.is(div(c, year, 100).1, 0)),
            c.is(div(c, year, 400).1, 0),
        ),
    );
    let months: Vec<_> = (1..=12).map(|m| c.is(month, m)).collect();
    c.constrain(c.sum(months.iter().copied()), enabled);
    let max = c.add(
        c.linear(
            &[31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
                .into_iter()
                .zip(&months)
                .map(|(n, &w)| (Fr::from(n), w))
                .collect::<Vec<_>>(),
            ZERO,
        ),
        c.mul(months[1], leap),
    );
    c.forbid(enabled, c.is(day, 0));
    c.range(c.sub(max, day), 5);
    let y = c.sub(year, c.add(months[0], months[1]));
    let mp = c.linear(
        &[
            (ONE, month),
            (Fr::from(12), c.add(months[0], months[1])),
            (-Fr::from(3), enabled),
        ],
        ZERO,
    );
    let days = c.linear(
        &[
            (Fr::from(365), y),
            (ONE, div(c, y, 4).0),
            (-ONE, div(c, y, 100).0),
            (ONE, div(c, y, 400).0),
            (
                ONE,
                div(c, c.linear(&[(Fr::from(153), mp)], Fr::from(2)), 5).0,
            ),
            (ONE, day),
        ],
        -Fr::from(719469),
    );
    let (hour, min, sec) = (pair(11), pair(14), pair(17));
    for (v, limit) in [(hour, 23), (min, 59), (sec, 59)] {
        c.range(c.linear(&[(-ONE, v)], Fr::from(limit)), 6);
    }
    let millis = c.linear(
        &[
            (Fr::from(86400000), days),
            (Fr::from(3600000), hour),
            (Fr::from(60000), min),
            (Fr::from(1000), sec),
        ],
        ZERO,
    );
    c.linear(
        &[
            (pow2(176), c.select(time, millis, days)),
            (pow2(240) * Fr::from(8), date),
            (pow2(240) * Fr::from(3), time),
        ],
        pow2(239),
    )
}

pub(crate) fn check(c: &Circuit, o: &Opening) -> Result<(), Error> {
    let [int, dec, date, time, string, boolean] = o.types;
    let num = c.add(int, dec);
    let temporal = c.add(date, time);
    let t = &o.text;
    if c.val(num) == ONE && c.word(t.len) > 32 {
        return Err(Error::Capacity("ACIR numeric lexical bytes".into()));
    }
    if c.val(time) == ONE && c.word(t.len) != 20 {
        return Err(Error::Unsupported(
            "ACIR dateTime outside whole-second UTC form".into(),
        ));
    }
    if t.live.len() > 32 {
        c.forbid(c.add(num, temporal), t.live[32]);
    }
    c.implies(num, o.cell[4], number(c, t, num, dec)?);
    c.implies(temporal, o.cell[4], calendar(c, t, date, time));
    let matches = |s: &[u8]| {
        let len = c.is(t.len, s.len() as u32);
        let value = s.iter().fold(0u64, |v, &x| v * 256 + u64::from(x));
        c.mul(len, c.eq(c.pack(&t.bytes[..s.len()], 8), c.constant(value)))
    };
    let yes = c.or(matches(b"true"), matches(b"1"));
    let no = c.or(matches(b"false"), matches(b"0"));
    c.implies(boolean, c.add(yes, no), c.one());
    c.implies(
        boolean,
        o.cell[4],
        c.linear(&[(pow2(232), yes)], Fr::from(5) * pow2(240)),
    );
    let mut prefix = t.live[30];
    for i in 0..30 {
        prefix = c.or(prefix, c.mul(t.live[i], c.is(t.bytes[i], 0)));
    }
    let key = c.linear(
        &[(ONE, c.pack(&t.bytes[..30], 8)), (pow2(240), prefix)],
        Fr::from(6) * pow2(240),
    );
    c.implies(string, o.cell[4], key);
    Ok(())
}

// Used only to find witness bytes. A read reopens the entire typed frame,
// checks its identity and matches every cell field, including the parsed key.
use super::term::{self, TermWire};
use oxrdf::{Literal, Term};
use sparq_zk_query::{plan::Plan, Error};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

#[derive(Default)]
pub(crate) struct Reads {
    hints: RefCell<HashMap<Fr, Term>>,
    checked: RefCell<HashSet<(W, TermWire)>>,
}
impl Reads {
    pub fn record(&self, c: &Circuit, t: TermWire, value: &Term) {
        if matches!(value, Term::Literal(_)) {
            self.hints.borrow_mut().insert(c.val(t[2]), value.clone());
        }
    }
    pub fn literal_hint(&self, c: &Circuit, t: TermWire) -> Option<Literal> {
        match self.hints.borrow().get(&c.val(t[2]))? {
            Term::Literal(literal) => Some(literal.clone()),
            _ => None,
        }
    }
    pub fn literal(&self, literal: Literal) {
        let t = Term::from(literal);
        let identity = sparq_merkle_suite::poseidon::term_cell(&t, 0)
            .unwrap()
            .identity;
        self.hints.borrow_mut().insert(identity, t);
    }
    pub fn check(&self, c: &Circuit, t: TermWire, live: W, plan: &Plan) -> Result<(), Error> {
        if !self.checked.borrow_mut().insert((live, t)) {
            return Ok(());
        }
        let previous = c.section.replace("scalar");
        let enabled = c.mul(live, c.is(t[1], 3));
        let hints = self.hints.borrow();
        let opening = term::object(
            c,
            hints.get(&c.val(t[2])),
            plan.opening_profile().limits().object as usize,
        )?;
        check(c, &opening)?;
        for (a, b) in t.into_iter().zip(opening.cell) {
            c.implies(enabled, a, b);
        }
        c.section.set(previous);
        Ok(())
    }
}

pub fn magnitude(c: &Circuit, x: W) -> Result<(W, W), Error> {
    let value = c.val(x);
    if value.min(-value) >= pow2(112) {
        return Err(Error::Capacity("ACIR numeric magnitude".into()));
    }
    let negative = c.bit(value > -value);
    let mag = c.select(negative, c.linear(&[(-ONE, x)], ZERO), x);
    c.range(mag, 112);
    Ok((mag, negative))
}

// A derived numeric literal must have exactly the canonical spelling.
// Reparse the constrained frame, ruling out plus, leading zeros, negative
// zero and redundant fractional zeros. Decimals always include a fraction.
pub fn numeric(c: &Circuit, reads: &Reads, n: W, decimal: W) -> Result<TermWire, Error> {
    let (absolute, minus) = magnitude(c, n)?;
    let mag = c.word(absolute);
    const SCALE: u128 = 1_000_000_000_000_000_000;
    let mut lex = (mag / SCALE).to_string();
    if c.val(minus) == ONE {
        lex.insert(0, '-');
    }
    let is_decimal = c.val(decimal) == ONE;
    if is_decimal {
        let f = format!("{:018}", mag % SCALE);
        lex.push('.');
        lex.push_str(if mag.is_multiple_of(SCALE) {
            "0"
        } else {
            f.trim_end_matches('0')
        });
    }
    let datatype = if is_decimal {
        oxrdf::vocab::xsd::DECIMAL
    } else {
        oxrdf::vocab::xsd::INTEGER
    };
    let literal = Literal::new_typed_literal(lex, datatype);
    reads.literal(literal.clone());
    let opening = term::object(c, Some(&literal.into()), 36)?;
    let t = &opening.text;
    c.constrain(opening.types[0], c.not(decimal));
    c.constrain(opening.types[1], decimal);
    c.constrain(opening.cell[4], c.linear(&[(ONE, n)], bias()));
    c.constrain(opening.cell[4], number(c, t, c.one(), decimal)?);
    c.constrain(c.is(t.bytes[0], 45), minus);
    c.forbid(minus, c.is(absolute, 0));
    let first = c.select(minus, t.bytes[1], t.bytes[0]);
    let second = c.select(minus, t.bytes[2], t.bytes[1]);
    c.fix(c.is(first, 43), 0);
    c.fix(c.is(first, 46), 0);
    c.implies(
        c.is(first, 48),
        c.or(c.is(second, 0), c.is(second, 46)),
        c.one(),
    );
    let mut dotted = c.zero();
    for (i, &b) in t.bytes.iter().enumerate() {
        let dot = c.is(b, 46);
        dotted = c.add(dotted, dot);
        let next = t.live.get(i + 1).copied().unwrap_or(c.zero());
        c.implies(dot, next, c.one());
        if i > 0 {
            let final_zero = c.mul(c.mul(decimal, c.not(next)), c.is(b, 48));
            c.implies(final_zero, t.bytes[i - 1], c.constant(46));
        }
    }
    c.constrain(dotted, decimal);
    Ok(opening.cell)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_magnitude_is_strictly_below_the_scaled_limit() {
        let limit = pow2(112);
        for sign in [ONE, -ONE] {
            let c = Circuit::default();
            let (mag, negative) = magnitude(&c, c.input(sign * (limit - ONE))).unwrap();
            c.check().unwrap();
            assert_eq!(c.val(mag), limit - ONE);
            assert_eq!(c.val(negative) == ONE, sign == -ONE);
            assert_eq!(
                magnitude(&c, c.input(sign * limit)),
                Err(Error::Capacity("ACIR numeric magnitude".into()))
            );
        }
    }

    #[test]
    fn a_read_rejects_a_different_key_for_the_signed_spelling() {
        for (text, ty) in [
            ("1.00", "decimal"),
            ("2024-02-29", "date"),
            ("true", "boolean"),
            ("abc", "string"),
        ] {
            let c = Circuit::default();
            let lit = Literal::new_typed_literal(
                text,
                oxrdf::NamedNode::new_unchecked(format!("{}{ty}", term::XSD)),
            );
            let mut opening = term::object(&c, Some(&lit.into()), 32).unwrap();
            check(&c, &opening).unwrap();
            c.check().unwrap();
            opening.cell[4] = c.add(opening.cell[4], c.one());
            check(&c, &opening).unwrap();
            assert!(c.check().is_err(), "{ty}");
        }
    }
}
