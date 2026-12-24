//! Mirror the engine's numeric value tower and cast spellings for the
//! holder. Numeric coercion is distinct from RDF term identity. Exact
//! arithmetic deviates from the engine's: see [`Number`].
use crate::{
    plan::{Compare, Expr, Slot, TermOp as Op},
    Error,
};
use oxrdf::{vocab::xsd, Literal, Term};
use sparq_substrate::numeric::{as_numeric, parse_xsd_f32, parse_xsd_f64, ArithOp, Dec, Num};

fn trimmed(mut value: String, fraction: bool) -> String {
    if let Some(dot) = value.find('.') {
        let len = value.trim_end_matches('0').len();
        value.truncate(if fraction {
            len.max(dot + 2)
        } else if len == dot + 1 {
            dot
        } else {
            len
        });
    } else if fraction {
        value.push_str(".0");
    }
    value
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

    /// The engine's own integer tier holds only this value.
    fn small(self) -> Option<i64> {
        let d = self.exact().filter(|_| self.integer)?;
        i64::try_from(d.mant).ok()
    }

    /// An integer that the engine reads as a decimal.
    pub(crate) fn wide(self) -> bool {
        self.integer && self.small().is_none()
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
            ArithOp::Add => a.checked_add(b),
            ArithOp::Sub => a.checked_sub(b),
            ArithOp::Mul => a.checked_mul(b),
            ArithOp::Div if b.mant == 0 => return Ok(None),
            ArithOp::Div => a.checked_div(b),
        };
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

#[derive(Clone, Copy)]
pub(crate) struct Operand<'a> {
    /// The spelling of a valid literal outside the exact tower.
    pub(crate) beyond: Option<&'a str>,
    /// A computed value outside the exact tower. It can take part in a
    /// comparison only through `decimal`. Any other use is a refusal.
    pub(crate) lost: bool,
    pub(crate) number: Option<Number>,
    pub(crate) identity: bool,
    pub(crate) decimal: Option<Dec>,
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
            decimal: literal
                .filter(|l| {
                    sparq_core::exact_numeric_literal_valid(l.value(), l.datatype().as_str())
                })
                .and_then(|l| Dec::parse(l.value())),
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
            decimal: self.decimal.zip(other.decimal).and_then(|(x, y)| match op {
                ArithOp::Add => x.checked_add(y),
                ArithOp::Sub => x.checked_sub(y),
                ArithOp::Mul => x.checked_mul(y),
                ArithOp::Div => None,
            }),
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
            // cmp_expr and eq_expr try exact decimal arithmetic first.
            // IN instead compares the promoted RDF values of its arguments.
            let x = amount(a, &lookup);
            let y = amount(b, &lookup);
            match x.decimal.zip(y.decimal).and_then(|(a, b)| a.cmp(b)) {
                Some(order) => Some(relation(*op, order)),
                None => compare(*op, x, y)?,
            }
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
    Ok(value.map(|n| result(n, false)))
}

pub(crate) fn result(number: Number, canonical: bool) -> Term {
    if let (0, Some(d)) = (number.rank(), number.exact()) {
        return Literal::new_typed_literal(d.lexical(), xsd::INTEGER).into();
    }
    let value = number.num();
    let text = if canonical {
        value.canonical_lexical()
    } else {
        value.lexical()
    };
    let text = if matches!(value, Num::Dec(_)) && text.contains('.') {
        trimmed(text, true)
    } else {
        text
    };
    Literal::new_typed_literal(text, value.datatype()).into()
}

fn plain_float(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{value:.1}")
    } else {
        value.to_string()
    }
}

fn cast(op: Op, input: &Term) -> Result<Option<Term>, Error> {
    if let (Op::CastString, Term::NamedNode(iri)) = (op, input) {
        return Ok(Some(Literal::new_simple_literal(iri.as_str()).into()));
    }
    let Some(l) = literal(input) else {
        return Ok(None);
    };
    let lexical = l.value();
    let string =
        (l.datatype() == xsd::STRING).then(|| lexical.trim_matches([' ', '\t', '\r', '\n']));
    let boolean = boolean(l);
    let number = Number::of(l);
    // Every exact value outside the tower has a nonzero digit, so its
    // effective value is known. Its spelling is still its string.
    let outside = number.is_none() && plain(l);
    if outside && !matches!(op, Op::CastBoolean | Op::CastString) {
        return Err(beyond());
    }
    // The target grammar of a string and its exact value, if it has one.
    let parsed = |dt: oxrdf::NamedNodeRef<'_>| match string {
        // Dec's parser trims Unicode whitespace. XSD permits only the
        // XML whitespace stripped above.
        Some(text) if sparq_core::numeric_literal_valid(text, dt.as_str()) => {
            Dec::parse_lexical(text).ok_or_else(beyond).map(Some)
        }
        _ => Ok(None),
    };
    let result = match op {
        Op::CastString => {
            let value = match (boolean, number.map(Number::num)) {
                (Some(b), _) => b.to_string(),
                (_, Some(Num::Dec(d))) => trimmed(d.lexical(), false),
                (_, Some(Num::Float(f))) if f.is_finite() => f.to_string(),
                (_, Some(Num::Double(d))) if d.is_finite() => d.to_string(),
                (_, Some(n)) => n.lexical(),
                _ => lexical.to_owned(),
            };
            Literal::new_simple_literal(value)
        }
        Op::CastBoolean => Literal::from(match (boolean, number.map(Number::num)) {
            (Some(b), _) => b,
            (_, Some(n)) => !n.is_zero() && !n.is_nan(),
            _ if outside => true,
            _ => match string {
                Some("true" | "1") => true,
                Some("false" | "0") => false,
                _ => return Ok(None),
            },
        }),
        Op::CastInteger => {
            let whole = |d: Dec| 10i128.checked_pow(d.scale).map_or(0, |p| d.mant / p);
            let value = match (boolean, number.map(Number::num)) {
                (Some(b), _) => i128::from(b),
                (_, Some(Num::Dec(d))) => whole(d),
                (_, Some(n)) => {
                    let lower = i128::MIN as f64;
                    let f = n.f64();
                    if !f.is_finite() {
                        return Ok(None);
                    }
                    if !(lower..-lower).contains(&f) {
                        return Err(beyond());
                    }
                    f as i128
                }
                _ => match parsed(xsd::INTEGER)? {
                    Some(d) => whole(d),
                    None => return Ok(None),
                },
            };
            return Ok(Some(result(Number::integer(value), false)));
        }
        Op::CastDecimal | Op::CastFloat | Op::CastDouble => {
            let decimal = op == Op::CastDecimal;
            let single = op == Op::CastFloat;
            let dt = if decimal {
                xsd::DECIMAL
            } else if single {
                xsd::FLOAT
            } else {
                xsd::DOUBLE
            };
            let small = number.and_then(Number::small);
            let value = match (boolean, number.map(Number::num)) {
                (Some(b), _) if decimal => if b { "1.0" } else { "0.0" }.to_owned(),
                (Some(b), _) => if b { "1.0E0" } else { "0E0" }.to_owned(),
                _ if small == Some(0) => "0".into(),
                // The engine adds a point only within its integer tier.
                (_, Some(Num::Dec(d))) if small.is_some() => format!("{}.0", d.mant),
                (_, Some(Num::Dec(d))) => d.lexical(),
                (_, Some(n)) if decimal && !n.f64().is_finite() => return Ok(None),
                (_, Some(n)) => plain_float(n.f64()),
                _ if decimal => match parsed(dt)? {
                    Some(d) => trimmed(d.lexical(), true),
                    None => return Ok(None),
                },
                _ => {
                    let Some(text) = string else {
                        return Ok(None);
                    };
                    let value = if text.parse::<i64>().is_ok() {
                        Some(text.to_owned())
                    } else if single {
                        parse_xsd_f32(text).map(|f| {
                            if f.is_finite() {
                                format!("{f:E}")
                            } else {
                                Num::Float(f).lexical()
                            }
                        })
                    } else {
                        parse_xsd_f64(text).map(|f| {
                            if f.is_finite() {
                                format!("{f:E}")
                            } else {
                                Num::Double(f).lexical()
                            }
                        })
                    };
                    match value {
                        Some(value) => value,
                        None => return Ok(None),
                    }
                }
            };
            Literal::new_typed_literal(value, dt)
        }
        _ => unreachable!("numeric or string cast"),
    };
    Ok(Some(result.into()))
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
