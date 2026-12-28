//! Numeric values, their arithmetic, the casts of SPARQL and the canonical
//! forms of XSD 1.1. Numeric coercion is distinct from RDF term identity.
//! Constants and private values share every rule here: see [`Number`].
use crate::{
    plan::{Compare, Expr, Slot, TermOp as Op},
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

    pub(crate) fn negated(self) -> Result<Self, Error> {
        self.unary(Op::Negative)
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
    pub(crate) identity: bool,
}

impl<'a> Operand<'a> {
    pub(crate) fn constant(term: &'a Term) -> Self {
        let identity = match term {
            Term::Literal(l) => l.language().is_some(),
            _ => true,
        };
        Self::read(Some(term), identity)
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
    // Numeric equality with an IRI, blank node or language string is
    // false. A failed arithmetic operand instead propagates its error.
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
    if pair.is_some() || a.beyond.is_some() || b.beyond.is_some() {
        let lexical = |v: Operand<'_>| match v.beyond {
            Some(text) => Some(text.to_owned()),
            None => exact(v).map(Dec::lexical),
        };
        return sparq_substrate::numeric::cmp_plain_decimal(&lexical(a)?, &lexical(b)?).map(Some);
    }
    Some(a.number?.num().cmp_relational(b.number?.num()))
}

pub(crate) fn relation(op: Compare, order: std::cmp::Ordering) -> bool {
    match op {
        Compare::Equal => order.is_eq(),
        Compare::Less => order.is_lt(),
        Compare::LessOrEqual => order.is_le(),
        Compare::Greater => order.is_gt(),
        Compare::GreaterOrEqual => order.is_ge(),
    }
}

fn logical(a: Option<bool>, b: Option<bool>, decisive: bool) -> Option<bool> {
    if a == Some(decisive) || b == Some(decisive) {
        Some(decisive)
    } else {
        a.and(b)
    }
}

// A direct list member retains its RDF identity. An arithmetic subtree
// instead produces a promoted number or an expression error. Blank nodes
// carry their scoped cell and have no lexical opening.
#[derive(Clone, Copy)]
pub(crate) struct Source<'a> {
    pub(crate) term: Option<&'a Term>,
    pub(crate) blank: Option<crate::interp::Cell>,
}

fn boolean(l: &Literal) -> Option<bool> {
    if l.datatype() != xsd::BOOLEAN {
        return None;
    }
    match l.value() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

pub(crate) fn direct(op: Compare, x: Source<'_>, y: Source<'_>) -> Result<Option<bool>, Error> {
    use crate::temporal::{is_calendar, place, well_formed};
    let eq = op == Compare::Equal;
    if x.blank.is_some() || y.blank.is_some() {
        return Ok(match (x.blank, y.blank) {
            (Some(a), Some(b)) if eq => Some(a.same_term(b)),
            _ if eq && (x.term.is_some() || y.term.is_some()) => Some(false),
            _ => None,
        });
    }
    let (Some(x), Some(y)) = (x.term, y.term) else {
        return Ok(None);
    };
    let (Term::Literal(a), Term::Literal(b)) = (x, y) else {
        return Ok(eq.then_some(x == y));
    };
    if eq && a == b {
        return Ok(Some(!as_numeric(a).is_some_and(Num::is_nan)));
    }
    let (s, t) = (a.datatype().as_str(), b.datatype().as_str());
    if !is_calendar(s) && !is_calendar(t) {
        return Ok(untimed(op, a, b));
    }
    if (is_calendar(s) && !well_formed(a.value(), s))
        || (is_calendar(t) && !well_formed(b.value(), t))
    {
        return Ok(None);
    }
    if !is_calendar(s) || !is_calendar(t) {
        let tagged = a.language().is_some() || b.language().is_some();
        return Ok((eq && tagged).then_some(false));
    }
    // A date is never a dateTime. Only one family needs the instants.
    if (a.datatype() == xsd::DATE) != (b.datatype() == xsd::DATE) {
        return Ok(eq.then_some(false));
    }
    let order = place(a.value(), s)?
        .zip(place(b.value(), t)?)
        .and_then(|(x, y)| x.compare(y));
    Ok(order.map(|order| relation(op, order)))
}

// Two distinct literals of which neither has a calendar datatype.
fn untimed(op: Compare, a: &Literal, b: &Literal) -> Option<bool> {
    let eq = op == Compare::Equal;
    let order = if a.language().is_some() || b.language().is_some() {
        if a.language() != b.language() {
            return eq.then_some(false);
        }
        a.value().cmp(b.value())
    } else if a.datatype() == xsd::BOOLEAN || b.datatype() == xsd::BOOLEAN {
        boolean(a)?.cmp(&boolean(b)?)
    } else if plain(a) && plain(b) {
        sparq_substrate::numeric::cmp_plain_decimal(a.value(), b.value())?
    } else if let (Some(left), Some(right)) = (as_numeric(a), as_numeric(b)) {
        return Some(
            left.cmp_relational(right)
                .is_some_and(|ord| relation(op, ord)),
        );
    } else {
        let dt = a.datatype();
        if dt != b.datatype()
            || !dt.as_str().starts_with("http://www.w3.org/2001/XMLSchema#")
            || sparq_core::is_integer_datatype(dt.as_str())
            || dt == xsd::DECIMAL
            || dt == xsd::DOUBLE
            || dt == xsd::FLOAT
        {
            return None;
        }
        a.value().cmp(b.value())
    };
    Some(relation(op, order))
}

fn effective_boolean(source: Source<'_>) -> Option<bool> {
    let l = literal(source.term?)?;
    let dt = l.datatype();
    if dt == xsd::STRING || l.language().is_some() {
        Some(!l.value().is_empty())
    } else if dt == xsd::BOOLEAN {
        Some(boolean(l).unwrap_or(false))
    } else if dt == xsd::DECIMAL || sparq_core::is_integer_datatype(dt.as_str()) {
        Some(plain(l) && l.value().bytes().any(|b| matches!(b, b'1'..=b'9')))
    } else if dt == xsd::FLOAT || dt == xsd::DOUBLE {
        Some(as_numeric(l).is_some_and(|n| !n.is_zero() && !n.is_nan()))
    } else {
        None
    }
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
/// an invalid literal and a language-tagged string.
fn cast(op: Op, input: &Term) -> Result<Option<Term>, Error> {
    let l = match input {
        Term::Literal(l) => l,
        Term::NamedNode(iri) if op == Op::CastString => {
            return Ok(Some(Literal::new_simple_literal(iri.as_str()).into()))
        }
        _ => return Ok(None),
    };
    if op == Op::CastString {
        return Ok(string_text(l).map(|text| Literal::new_simple_literal(text).into()));
    }
    // Read a string in the lexical space of the target.
    let read;
    let string = l.datatype() == xsd::STRING;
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
        return crate::lexical::xsd_string(l.value()).then(|| l.value().to_owned());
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
    Number::of(l).map(|n| float_string(n.num()))
}

pub(crate) fn against_literal(
    op: Compare,
    term: Option<&Term>,
    identity: bool,
    constant: &Literal,
) -> Option<bool> {
    if op == Compare::Equal && identity {
        return Some(false);
    }
    let l = literal(term?)?;
    if constant.datatype() == xsd::STRING {
        return (l.datatype() == xsd::STRING)
            .then(|| relation(op, l.value().cmp(constant.value())));
    }
    if plain(l) {
        return sparq_substrate::numeric::cmp_plain_decimal(l.value(), constant.value())
            .map(|o| relation(op, o));
    }
    // Neither operand is computed, so neither can leave the tower.
    let operand = |l| Operand::from_literal(Some(l), false);
    let order = ordered(operand(l), operand(constant))?;
    Some(order.is_some_and(|o| relation(op, o)))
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
