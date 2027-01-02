//! Numeric values, their arithmetic, the casts of SPARQL and the canonical
//! forms of XSD 1.1. Numeric coercion is distinct from RDF term identity.
//! Constants and private values share every rule here: see [`Number`].
use crate::{
    plan::{Compare, Expr, Slot, TermOp as Op},
    value::{
        boolean, compare as direct, distinct_from_numbers, effective_boolean, logical, relation,
        Images, Source,
    },
    Error,
};
use num_bigint::BigInt;
use oxrdf::{vocab::xsd, Literal, Term};
use sparq_substrate::numeric::{as_numeric, split_decimal, ArithOp, Dec, Num};

/// The canonical form of a valid decimal lexical of any length. A decimal
/// has a fractional digit, an integer and a string cast need none.
fn exact_text(text: &str, point: bool) -> String {
    let (negative, whole, fraction) = split_decimal(text).expect("decimal digits");
    let sign = if negative && !(whole.is_empty() && fraction.is_empty()) {
        "-"
    } else {
        ""
    };
    let whole = if whole.is_empty() { "0" } else { whole };
    match fraction {
        "" if point => format!("{sign}{whole}.0"),
        "" => format!("{sign}{whole}"),
        _ => format!("{sign}{whole}.{fraction}"),
    }
}

/// The digits and the decimal exponent of a finite nonzero IEEE value by the
/// canonical mapping of XSD 1.1: round its exact value half up at the fewest
/// digits that still denote it. The shortest spelling that rounds to the
/// value can differ, because it need not be the nearest one of its length.
pub(crate) fn significant(value: Num) -> (String, i32) {
    let exact = format!("{:.1074e}", value.f64().abs());
    let (mantissa, exponent) = exact.split_once('e').expect("exponent");
    let digits = mantissa.replace('.', "");
    let exponent: i32 = exponent.parse().expect("exponent");
    (1..=17)
        .find_map(|n| {
            let (kept, rest) = digits.split_at(n);
            let up = u64::from(rest.as_bytes()[0] >= b'5');
            let rounded = (kept.parse::<u64>().expect("digits") + up).to_string();
            // A carry out of the first digit leaves a power of ten.
            let exponent = exponent + (rounded.len() - n) as i32;
            let text = format!("{}.{}e{exponent}", &rounded[..1], &rounded[1..]);
            let same = match value {
                Num::Float(f) => text.parse() == Ok(f.abs()),
                _ => text.parse() == Ok(value.f64().abs()),
            };
            same.then(|| (rounded.trim_end_matches('0').to_owned(), exponent))
        })
        .expect("seventeen digits denote a double")
}

/// The canonical form of a float or a double.
fn float_text(value: Num) -> String {
    let v = value.f64();
    let sign = if v.is_sign_negative() { "-" } else { "" };
    if v.is_nan() {
        "NaN".into()
    } else if v.is_infinite() {
        format!("{sign}INF")
    } else if v == 0.0 {
        format!("{sign}0.0E0")
    } else {
        let (digits, exponent) = significant(value);
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() { "0" } else { rest };
        format!("{sign}{first}.{rest}E{exponent}")
    }
}

/// The string cast of a float or a double: plain digits from one millionth
/// up to one million, otherwise the canonical form.
fn float_string(value: Num) -> String {
    let v = value.f64();
    if v == 0.0 {
        return if v.is_sign_negative() { "-0" } else { "0" }.into();
    }
    if !(1e-6..1e6).contains(&v.abs()) {
        return float_text(value);
    }
    let (mut digits, exponent) = significant(value);
    let point = 1 + exponent;
    if point < 1 {
        digits.insert_str(0, &"0".repeat((1 - point) as usize));
    }
    let point = point.max(1) as usize;
    while digits.len() < point {
        digits.push('0');
    }
    digits.insert(point, '.');
    exact_text(
        &format!("{}{digits}", if v < 0.0 { "-" } else { "" }),
        false,
    )
}

/// The closest decimal with at most 18 fractional digits to the exact value
/// of a finite float or double. A tie takes the one closer to zero.
fn float_decimal(value: f64) -> String {
    let exact = format!("{value:.1074}");
    let (kept, rest) = exact.split_at(exact.len() - 1074 + 18);
    let away = rest.trim_end_matches('0') > "5";
    if !away {
        return exact_text(kept, true);
    }
    // A value with a fraction has at most sixteen whole digits.
    let mant: i128 = kept.replace('.', "").parse().expect("scaled double");
    let mant = mant + if value < 0.0 { -1 } else { 1 };
    exact_text(&Dec { mant, scale: 18 }.lexical(), true)
}

fn literal(input: &Term) -> Option<&Literal> {
    match input {
        Term::Literal(l) => Some(l),
        _ => None,
    }
}

fn operator(op: Op) -> ArithOp {
    match op {
        Op::Add => ArithOp::Add,
        Op::Sub | Op::ReverseSub => ArithOp::Sub,
        Op::Mul => ArithOp::Mul,
        Op::Div | Op::ReverseDiv => ArithOp::Div,
        _ => unreachable!("numeric operator"),
    }
}

/// A valid integer or decimal, or a result computed from them, has no
/// place in the exact tower.
pub(crate) fn beyond() -> Error {
    Error::Capacity(RANGE.into())
}

pub(crate) fn is_beyond(e: &Error) -> bool {
    matches!(e, Error::Capacity(reason) if reason == RANGE)
}

const RANGE: &str = "exact number outside the signed 128-bit range";

/// The circuit rounds a number of at most this many digits, counting leading
/// zeros and a sign. Keep it equal to `MAX_DIGITS` in term_image.nr.
const MAX_DIGITS: usize = 512;

/// Refuse a number that the circuit cannot round.
pub(crate) fn check_digits(text: &str, datatype: &str) -> Result<(), Error> {
    let numeric = [xsd::DECIMAL, xsd::FLOAT, xsd::DOUBLE]
        .iter()
        .any(|dt| dt.as_str() == datatype)
        || sparq_core::is_integer_datatype(datatype);
    let mantissa = text.split(['e', 'E']).next().unwrap_or("");
    let digits = mantissa.bytes().filter(|&b| b != b'.');
    let number = |b| matches!(b, b'0'..=b'9' | b'.' | b'+' | b'-');
    if numeric && digits.count() > MAX_DIGITS && mantissa.bytes().all(number) {
        return Err(Error::Capacity("digits of a number".into()));
    }
    Ok(())
}

/// The prover's numeric tower. An exact value always holds a [`Num::Dec`]
/// mantissa of 128 bits, and an integer stays an integer over that entire
/// range. The engine instead leaves the integer type at 64 bits and then
/// promotes to a decimal or a double. Every operation here is exact, a
/// SPARQL type error (`None`), or a refusal ([`beyond`]).
#[derive(Clone, Copy)]
pub(crate) struct Number {
    value: Num,
    integer: bool,
}

impl Number {
    pub(crate) fn of(l: &Literal) -> Option<Self> {
        let value = as_numeric(l)?;
        Some(Self {
            value: value.to_dec().map_or(value, Num::Dec),
            integer: sparq_core::is_integer_datatype(l.datatype().as_str()),
        })
    }

    pub(crate) fn integer(mant: i128) -> Self {
        Self {
            value: Num::Dec(Dec { mant, scale: 0 }),
            integer: true,
        }
    }

    pub(crate) fn exact(self) -> Option<Dec> {
        self.value.to_dec()
    }

    /// The value for a comparison or an IEEE conversion.
    pub(crate) fn num(self) -> Num {
        self.value
    }

    /// The position in the XPath promotion order.
    pub(crate) fn rank(self) -> u8 {
        if self.integer {
            0
        } else {
            self.value.rank()
        }
    }

    pub(crate) fn binop(self, other: Self, op: ArithOp) -> Result<Option<Self>, Error> {
        let Some((a, b)) = self.exact().zip(other.exact()) else {
            let value = self.value.binop(other.value, op);
            return Ok(value.map(|value| Self {
                value,
                integer: false,
            }));
        };
        let value = match op {
            ArithOp::Add => aligned(a, b).and_then(|(x, y, s)| Some((x.checked_add(y)?, s))),
            ArithOp::Sub => aligned(a, b).and_then(|(x, y, s)| Some((x.checked_sub(y)?, s))),
            ArithOp::Mul => (a.mant.checked_mul(b.mant)).map(|n| (n, a.scale + b.scale)),
            ArithOp::Div if b.mant == 0 => return Ok(None),
            ArithOp::Div => quotient(a, b),
        }
        .map(|(mant, scale)| Dec { mant, scale });
        Ok(Some(Self {
            value: Num::Dec(value.ok_or_else(beyond)?),
            integer: self.integer && other.integer && op != ArithOp::Div,
        }))
    }

    fn unary(self, op: Op) -> Result<Self, Error> {
        let value = match op {
            Op::Negative => self.value.neg(),
            Op::Abs => self.value.abs(),
            Op::Round => self.value.round(),
            Op::Ceil => self.value.ceil(),
            Op::Floor => self.value.floor(),
            _ => unreachable!("unary numeric operation"),
        };
        // Only the sign of the least mantissa can leave the exact tier.
        if value.rank() != self.value.rank() {
            return Err(beyond());
        }
        Ok(Self { value, ..self })
    }
}

/// Both integers at the larger scale. Each must stay in range there.
fn aligned(a: Dec, b: Dec) -> Option<(i128, i128, u32)> {
    let scale = a.scale.max(b.scale);
    let at = |d: Dec| match d.mant {
        0 => Some(0),
        n => n.checked_mul(10i128.checked_pow(scale - d.scale)?),
    };
    Some((at(a)?, at(b)?, scale))
}

/// The quotient at the least scale from 1 to 18 that is exact, or else at 18,
/// rounded half away from zero. Only the quotient itself must be in range.
fn quotient(a: Dec, b: Dec) -> Option<(i128, u32)> {
    let power = |n: u32| BigInt::from(10).pow(n);
    let numerator = BigInt::from(a.mant) * power(18 + b.scale);
    let divisor = BigInt::from(b.mant) * power(a.scale);
    let mut scale = 18;
    let mut value = &numerator / &divisor;
    let twice: BigInt = (&numerator % &divisor) * 2;
    let zero = BigInt::from(0);
    if twice == zero {
        while scale > 1 && &value % 10 == zero {
            value /= 10;
            scale -= 1;
        }
    } else if twice.magnitude() >= divisor.magnitude() {
        value += if (a.mant < 0) == (b.mant < 0) { 1 } else { -1 };
    }
    Some((i128::try_from(value).ok()?, scale))
}

#[derive(Clone, Copy)]
pub(crate) struct Operand<'a> {
    /// The spelling of a valid literal outside the exact tower.
    pub(crate) beyond: Option<&'a str>,
    /// A computed value outside the exact tower. Every use is a refusal.
    pub(crate) lost: bool,
    pub(crate) number: Option<Number>,
    /// A term that differs from every number.
    pub(crate) identity: bool,
}

impl<'a> Operand<'a> {
    pub(crate) fn constant(term: &'a Term) -> Self {
        Self::read(Some(term), distinct_from_numbers(term))
    }

    pub(crate) fn read(term: Option<&'a Term>, identity: bool) -> Self {
        Self::from_literal(term.and_then(literal), identity)
    }

    fn from_literal(literal: Option<&'a Literal>, identity: bool) -> Self {
        let number = literal.and_then(Number::of);
        Self {
            beyond: literal
                .filter(|l| number.is_none() && plain(l))
                .map(Literal::value),
            lost: false,
            number,
            identity,
        }
    }

    // The operand is a number, whether or not the tower can hold it.
    fn numeric(&self) -> bool {
        self.number.is_some() || self.beyond.is_some() || self.lost
    }

    fn apply(self, other: Self, op: ArithOp) -> Self {
        let divisor = other.number.and_then(Number::exact);
        let (number, lost) = match self.number.zip(other.number) {
            Some((x, y)) => match x.binop(y, op) {
                Ok(n) => (n, false),
                Err(_) => (None, true),
            },
            None => (
                None,
                self.numeric()
                    && other.numeric()
                    && !(op == ArithOp::Div && divisor.is_some_and(|d| d.mant == 0)),
            ),
        };
        Operand {
            beyond: None,
            lost,
            number,
            identity: false,
        }
    }

    fn value(self) -> Result<Option<Number>, Error> {
        if self.lost || self.beyond.is_some() {
            Err(beyond())
        } else {
            Ok(self.number)
        }
    }
}

pub(crate) fn amount<'a>(e: &Expr, lookup: &impl Fn(&Slot) -> Operand<'a>) -> Operand<'a> {
    match e {
        Expr::Term(s) => lookup(s),
        Expr::Call(op, args) => {
            let b = amount(&args[1], lookup);
            amount(&args[0], lookup).apply(b, operator(*op))
        }
        _ => unreachable!("checked arithmetic expression"),
    }
}

fn compare(op: Compare, a: Operand<'_>, b: Operand<'_>) -> Result<Option<bool>, Error> {
    // A resource and every value of another datatype differ from a number.
    // A failed arithmetic operand instead propagates its error.
    if op == Compare::Equal && ((a.identity && b.numeric()) || (b.identity && a.numeric())) {
        return Ok(Some(false));
    }
    if a.lost || b.lost {
        return if a.numeric() && b.numeric() {
            Err(beyond())
        } else {
            Ok(None)
        };
    }
    Ok(ordered(a, b).map(|order| order.is_some_and(|o| relation(op, o))))
}

// The inner option is empty for an unordered pair, the outer for an error.
fn ordered(a: Operand<'_>, b: Operand<'_>) -> Option<Option<std::cmp::Ordering>> {
    // An exact literal can be valid beyond the numeric tower. A computed
    // integer or decimal still has an exact spelling to compare against it.
    let exact = |v: Operand<'_>| v.number.and_then(Number::exact);
    let pair = exact(a).zip(exact(b));
    if let Some(order) = pair.and_then(|(x, y)| x.cmp(y)) {
        return Some(Some(order));
    }
    // Scale alignment can overflow even though both promoted numbers
    // are exact. Their decimal spellings still determine a strict order.
    let lexical = |v: Operand<'_>| match v.beyond {
        Some(text) => Some(text.to_owned()),
        None => exact(v).map(Dec::lexical),
    };
    if let Some((x, y)) = lexical(a).zip(lexical(b)) {
        return sparq_substrate::numeric::cmp_plain_decimal(&x, &y).map(Some);
    }
    let images = |v: Operand<'_>| match v.beyond {
        Some(text) => Images::of_text(text),
        None => Some(Images::of(v.number?.num())),
    };
    Some(images(a)?.compare(images(b)?))
}

pub(crate) fn predicate<'a>(
    e: &Expr,
    source: &impl Fn(&Slot) -> Source<'a>,
) -> Result<Option<bool>, Error> {
    let lookup = |s: &Slot| {
        let x = source(s);
        x.term
            .map_or_else(|| Operand::read(None, x.blank.is_some()), Operand::constant)
    };
    Ok(match e {
        Expr::Term(slot) => effective_boolean(source(slot)),
        Expr::Compare(op, a, b) => {
            if let (Expr::Term(x), Expr::Term(y)) = (&**a, &**b) {
                return direct(*op, source(x), source(y));
            }
            compare(*op, amount(a, &lookup), amount(b, &lookup))?
        }
        Expr::And(a, b) | Expr::Or(a, b) => logical(
            predicate(a, source)?,
            predicate(b, source)?,
            matches!(e, Expr::Or(..)),
        ),
        Expr::Not(a) => predicate(a, source)?.map(|v| !v),
        Expr::In(a, list) => {
            let value = amount(a, &lookup);
            // A later match can still override an earlier expression error.
            let mut result = Some(false);
            for item in list {
                let eq = match (&**a, item) {
                    (Expr::Term(x), Expr::Term(y)) => direct(Compare::Equal, source(x), source(y))?,
                    _ => compare(Compare::Equal, value, amount(item, &lookup))?,
                };
                result = logical(result, eq, true);
            }
            result
        }
        _ => unreachable!("checked predicate"),
    })
}

// The substrate's arithmetic tower is finite, unlike XSD lexical validity.
// Comparison and unary plus also admit exact operands outside that tower.
pub(crate) fn plain(l: &Literal) -> bool {
    plain_parts(l.value(), l.datatype().as_str())
}

pub(crate) fn plain_parts(value: &str, datatype: &str) -> bool {
    (datatype == xsd::DECIMAL.as_str() || sparq_core::is_integer_datatype(datatype))
        && sparq_core::numeric_literal_valid(value, datatype)
}

pub(crate) fn evaluate(op: Op, input: &Term, extra: Option<&Term>) -> Result<Option<Term>, Error> {
    if op.cast() {
        return cast(op, input);
    }
    let a = Operand::constant(input);
    if op == Op::Positive {
        return Ok(a.numeric().then(|| input.clone()));
    }
    let value = if op.binary_number() {
        let Some(b) = extra.map(Operand::constant) else {
            return Ok(None);
        };
        let (x, y) = if matches!(op, Op::ReverseSub | Op::ReverseDiv) {
            (b, a)
        } else {
            (a, b)
        };
        x.apply(y, operator(op)).value()?
    } else {
        a.value()?.map(|n| n.unary(op)).transpose()?
    };
    Ok(value.map(result))
}

/// The canonical literal of a computed number.
pub(crate) fn result(number: Number) -> Term {
    let (text, datatype) = match number.exact() {
        Some(d) if number.rank() == 0 => (d.lexical(), xsd::INTEGER),
        Some(d) => (exact_text(&d.lexical(), true), xsd::DECIMAL),
        None => (float_text(number.num()), number.num().datatype()),
    };
    Literal::new_typed_literal(text, datatype).into()
}

/// XML white space, which a cast removes around a string.
pub(crate) const SPACE: [char; 4] = [' ', '\t', '\r', '\n'];

/// Casts have the sources of SPARQL 17.5. Every other term is an error, also
/// an invalid literal and a language-tagged string. Only the cast to
/// `xsd:string` accepts each other literal and gives its lexical form.
fn cast(op: Op, input: &Term) -> Result<Option<Term>, Error> {
    let l = match input {
        Term::Literal(l) => l,
        Term::NamedNode(iri) if op == Op::CastString => {
            return Ok(Some(Literal::new_simple_literal(iri.as_str()).into()))
        }
        _ => return Ok(None),
    };
    let string = l.datatype() == xsd::STRING;
    if string {
        // The circuit reads the number in a string for every target.
        check_digits(l.value().trim_matches(SPACE), xsd::DECIMAL.as_str())?;
    }
    if op == Op::CastString {
        return Ok(string_text(l).map(|text| Literal::new_simple_literal(text).into()));
    }
    // Read a string in the lexical space of the target.
    let read;
    let l = if string {
        let target = match op {
            Op::CastInteger => xsd::INTEGER,
            Op::CastDecimal => xsd::DECIMAL,
            Op::CastFloat => xsd::FLOAT,
            Op::CastDouble => xsd::DOUBLE,
            _ => xsd::BOOLEAN,
        };
        read = Literal::new_typed_literal(l.value().trim_matches(SPACE), target);
        &read
    } else {
        l
    };
    let source = if let Some(b) = boolean(l) {
        Number::integer(b.into())
    } else if let Some(n) = Number::of(l) {
        n
    } else if !plain(l) {
        return Ok(None);
    } else {
        // Trailing zeros of a string do not count towards its value.
        let value = string.then(|| Dec::parse(l.value())).flatten();
        Number {
            value: Num::Dec(value.ok_or_else(beyond)?),
            integer: false,
        }
    };
    let value = source.num();
    let number = |value| Number {
        value,
        integer: false,
    };
    Ok(Some(match op {
        Op::CastBoolean => Literal::from(!value.is_zero() && !value.is_nan()).into(),
        Op::CastFloat => result(number(Num::Float(value.f32()))),
        Op::CastDouble => result(number(Num::Double(value.f64()))),
        _ => match value {
            Num::Dec(d) if op == Op::CastInteger => result(Number::integer(
                10i128.checked_pow(d.scale).map_or(0, |p| d.mant / p),
            )),
            Num::Dec(_) => result(number(value)),
            _ if !value.f64().is_finite() => return Ok(None),
            _ if op == Op::CastDecimal => {
                Literal::new_typed_literal(float_decimal(value.f64()), xsd::DECIMAL).into()
            }
            _ => {
                let limit = i128::MIN as f64;
                if !(limit..-limit).contains(&value.f64().trunc()) {
                    return Err(beyond());
                }
                result(Number::integer(value.f64() as i128))
            }
        },
    }))
}

/// The cast of a literal to `xsd:string`.
fn string_text(l: &Literal) -> Option<String> {
    if l.datatype() == xsd::STRING {
        return (!crate::value::ill_typed_text(l.value())).then(|| l.value().to_owned());
    }
    if l.datatype() == xsd::DATE_TIME {
        return crate::lexical::date_time_text(l.value());
    }
    if let Some(b) = boolean(l) {
        return Some(b.to_string());
    }
    if plain(l) {
        return Some(exact_text(l.value(), false));
    }
    if let Some(n) = Number::of(l) {
        return Some(float_string(n.num()));
    }
    // An invalid literal is an error only for the datatypes above.
    let dt = l.datatype();
    let source = [xsd::BOOLEAN, xsd::DECIMAL, xsd::FLOAT, xsd::DOUBLE].contains(&dt)
        || sparq_core::is_integer_datatype(dt.as_str());
    (!source).then(|| l.value().to_owned())
}

impl crate::plan::Plan {
    /// Refuse a query whose constant arithmetic leaves the exact tower. No
    /// row can satisfy such a program.
    pub(crate) fn check_public_arithmetic(&self) -> Result<(), Error> {
        use crate::{plan::Operator, plan_closed::ClosedOperator as C};
        for node in &self.nodes {
            match &node.operator {
                Operator::Filter(_, e) => self.check_constants(e)?,
                Operator::Closed(C::Compute { bindings, .. }) => {
                    for (_, e) in bindings {
                        self.check_constants(e)?;
                    }
                }
                _ => (),
            }
        }
        Ok(())
    }

    fn check_constants(&self, e: &Expr) -> Result<(), Error> {
        match e {
            Expr::Call(op, args) if op.binary_number() => {
                let mut constant = true;
                e.visit_variables(&mut |_| constant = false);
                if constant {
                    let value = amount(e, &|slot| match slot {
                        Slot::Parameter(p) => match &self.parameters[*p as usize] {
                            crate::plan::Parameter::Term(term) => Operand::constant(term),
                            _ => unreachable!("numeric constant"),
                        },
                        Slot::Variable(_) => unreachable!("constant expression"),
                    });
                    return value.value().map(drop);
                }
                args.iter().try_for_each(|a| self.check_constants(a))
            }
            Expr::Call(_, args) => args.iter().try_for_each(|a| self.check_constants(a)),
            Expr::Compare(_, a, b) | Expr::And(a, b) | Expr::Or(a, b) => {
                self.check_constants(a)?;
                self.check_constants(b)
            }
            Expr::Not(a) => self.check_constants(a),
            Expr::In(a, list) => {
                self.check_constants(a)?;
                list.iter().try_for_each(|a| self.check_constants(a))
            }
            Expr::Term(_) | Expr::InList { .. } => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_constant_sums_must_fit_the_signed_range() {
        use crate::{
            capacity::Bounds,
            lower::lower,
            plan::{Operator, Parameter},
            plan_closed::ClosedOperator,
        };

        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        };
        let mut plan = lower("SELECT ?s WHERE { ?s ?p ?o }", bounds).unwrap();
        // Insert the sum after lowering so constant folding cannot remove it.
        let slot = u32::try_from(plan.parameters.len()).unwrap();
        let term = |n: i128| {
            Parameter::Term(Literal::new_typed_literal(n.to_string(), xsd::INTEGER).into())
        };
        plan.parameters.extend([term(1), term(0)]);
        let sum = Expr::Call(
            Op::Add,
            vec![
                Expr::Term(Slot::Parameter(slot)),
                Expr::Term(Slot::Parameter(slot + 1)),
            ],
        );
        for operator in [
            Operator::Filter(0, sum.clone()),
            Operator::Closed(ClosedOperator::Compute {
                input: 0,
                bindings: vec![(3, sum)],
            }),
        ] {
            plan.nodes.last_mut().unwrap().operator = operator;
            *plan.parameters.last_mut().unwrap() = term(i128::MAX - 1);
            assert_eq!(plan.check_public_arithmetic(), Ok(()));
            *plan.parameters.last_mut().unwrap() = term(i128::MAX);
            assert_eq!(plan.check_public_arithmetic(), Err(beyond()));
        }
    }

    #[test]
    fn a_number_wider_than_the_circuit_can_round_is_refused() {
        let core = include_str!("../../../zk/noir-query/core/src/term_image.nr");
        assert!(core.contains(&format!("global MAX_DIGITS: u32 = {MAX_DIGITS};")));
        let widest = format!("-0.{}E9", "1".repeat(MAX_DIGITS - 2));
        let wider = format!("{}1", "0".repeat(MAX_DIGITS));
        let double = xsd::DOUBLE.as_str();
        check_digits(&widest, double).unwrap();
        for datatype in [xsd::INTEGER, xsd::DECIMAL, xsd::FLOAT, xsd::DOUBLE] {
            let refused = check_digits(&wider, datatype.as_str());
            assert!(matches!(refused, Err(Error::Capacity(_))));
        }
        // The circuit does not read these as numbers.
        check_digits(&wider, xsd::STRING.as_str()).unwrap();
        check_digits(&wider.replace("00", "0:"), double).unwrap();
        let text: Term = Literal::new_simple_literal(wider).into();
        for op in [
            Op::CastString,
            Op::CastBoolean,
            Op::CastInteger,
            Op::CastDecimal,
            Op::CastFloat,
            Op::CastDouble,
        ] {
            assert!(matches!(cast(op, &text), Err(Error::Capacity(_))));
        }
    }

    // A computed operand compares as its term does, also with a literal that
    // the tower does not hold.
    #[test]
    fn a_wide_literal_compares_with_a_computed_number_as_with_its_term() {
        fn source(term: &Term) -> Source<'_> {
            Source {
                term: Some(term),
                blank: None,
            }
        }
        let literal = |text: &str, ty| Term::from(Literal::new_typed_literal(text, ty));
        let wide = ["", "-"].map(|sign| format!("{sign}1{}", "0".repeat(39)));
        let zero = literal("0", xsd::INTEGER);
        // It is above the range of a float and in that of a double.
        let huge = format!("4{}", "0".repeat(38));
        for (wide, near) in [(&wide[0], "1E39"), (&wide[1], "-1E39"), (&huge, "INF")] {
            let wide = literal(wide, xsd::INTEGER);
            for (text, ty) in [
                ("2.0E0", xsd::DOUBLE),
                (near, xsd::DOUBLE),
                ("NaN", xsd::DOUBLE),
                ("INF", xsd::FLOAT),
                ("-INF", xsd::FLOAT),
                ("0.0E0", xsd::FLOAT),
                ("1.5", xsd::DECIMAL),
            ] {
                let term = literal(text, ty);
                let computed =
                    Operand::constant(&term).apply(Operand::constant(&zero), ArithOp::Add);
                let sum = result(computed.number.unwrap());
                for op in [
                    Compare::Equal,
                    Compare::Less,
                    Compare::LessOrEqual,
                    Compare::Greater,
                    Compare::GreaterOrEqual,
                ] {
                    let constant = Operand::constant(&wide);
                    assert_eq!(
                        compare(op, constant, computed).unwrap(),
                        direct(op, source(&wide), source(&sum)).unwrap(),
                        "{wide} {op:?} {sum}"
                    );
                    assert_eq!(
                        compare(op, computed, constant).unwrap(),
                        direct(op, source(&sum), source(&wide)).unwrap(),
                        "{sum} {op:?} {wide}"
                    );
                }
            }
        }
    }
}
