//! Mirror the engine's numeric value tower and cast spellings for the
//! holder. Numeric coercion is distinct from RDF term identity.
use crate::plan::{Compare, Expr, Slot, TermOp as Op};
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

#[derive(Clone, Copy)]
pub(crate) struct Operand<'a> {
    pub(crate) beyond: Option<&'a str>,
    pub(crate) number: Option<Num>,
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
        let number = literal.and_then(as_numeric);
        Self {
            beyond: literal
                .filter(|l| number.is_none() && plain(l))
                .map(Literal::value),
            number,
            identity,
            decimal: literal
                .filter(|l| {
                    sparq_core::exact_numeric_literal_valid(l.value(), l.datatype().as_str())
                })
                .and_then(|l| Dec::parse(l.value())),
        }
    }
}

pub(crate) fn amount<'a>(e: &Expr, lookup: &impl Fn(&Slot) -> Operand<'a>) -> Operand<'a> {
    match e {
        Expr::Term(s) => lookup(s),
        Expr::Call(op, args) => {
            let a = amount(&args[0], lookup);
            let b = amount(&args[1], lookup);
            Operand {
                beyond: None,
                number: a
                    .number
                    .zip(b.number)
                    .and_then(|(x, y)| x.binop(y, operator(*op))),
                identity: false,
                decimal: a.decimal.zip(b.decimal).and_then(|(x, y)| match op {
                    Op::Add => x.checked_add(y),
                    Op::Sub => x.checked_sub(y),
                    Op::Mul => x.checked_mul(y),
                    _ => None,
                }),
            }
        }
        _ => unreachable!("checked arithmetic expression"),
    }
}

fn compare(op: Compare, a: Operand<'_>, b: Operand<'_>) -> Option<bool> {
    // An exact literal can be valid beyond the numeric tower. A computed
    // integer or decimal still has an exact spelling to compare against it.
    let exact = a
        .number
        .and_then(Num::to_dec)
        .zip(b.number.and_then(Num::to_dec));
    if let Some(order) = exact.and_then(|(x, y)| x.cmp(y)) {
        return Some(relation(op, order));
    }
    // Scale alignment can overflow even though both promoted numbers
    // are exact. Their decimal spellings still determine a strict order.
    if exact.is_some() || a.beyond.is_some() || b.beyond.is_some() {
        let lexical = |value: Operand<'_>| match value.beyond {
            Some(text) => Some(text.to_owned()),
            None => value
                .number
                .filter(|n| n.to_dec().is_some())
                .map(Num::lexical),
        };
        let order = sparq_substrate::numeric::cmp_plain_decimal(&lexical(a)?, &lexical(b)?)?;
        return Some(relation(op, order));
    }
    // Numeric equality with an IRI, blank node or language string is
    // false. A failed arithmetic operand instead propagates its error.
    if op == Compare::Equal
        && ((a.identity && b.number.is_some()) || (b.identity && a.number.is_some()))
    {
        return Some(false);
    }
    let Some(order) = a.number?.cmp_relational(b.number?) else {
        return Some(false);
    };
    Some(relation(op, order))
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

pub(crate) fn direct(op: Compare, x: Source<'_>, y: Source<'_>) -> Option<bool> {
    use sparq_core::temporal::ExactTemporal;
    let eq = op == Compare::Equal;
    if x.blank.is_some() || y.blank.is_some() {
        return match (x.blank, y.blank) {
            (Some(a), Some(b)) if eq => Some(a.same_term(b)),
            _ if eq && (x.term.is_some() || y.term.is_some()) => Some(false),
            _ => None,
        };
    }
    let (x, y) = (x.term?, y.term?);
    let (Term::Literal(a), Term::Literal(b)) = (x, y) else {
        return eq.then_some(x == y);
    };
    if eq && a == b {
        return Some(!as_numeric(a).is_some_and(Num::is_nan));
    }
    let temporal = |l: &Literal| {
        let dt = l.datatype();
        dt == xsd::DATE || dt == xsd::DATE_TIME || dt == xsd::DATE_TIME_STAMP
    };
    let order = if temporal(a) || temporal(b) {
        let x = ExactTemporal::of_lit(a.value(), a.datatype().as_str());
        let y = ExactTemporal::of_lit(b.value(), b.datatype().as_str());
        if (temporal(a) && x.is_none()) || (temporal(b) && y.is_none()) {
            return None;
        }
        if eq && (a.language().is_some() || b.language().is_some() || x?.kind != y?.kind) {
            return Some(false);
        }
        x?.compare(y?)?
    } else if a.language().is_some() || b.language().is_some() {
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

pub(crate) fn predicate<'a>(e: &Expr, source: &impl Fn(&Slot) -> Source<'a>) -> Option<bool> {
    let lookup = |s: &Slot| {
        let x = source(s);
        x.term
            .map_or_else(|| Operand::read(None, x.blank.is_some()), Operand::constant)
    };
    match e {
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
                None => compare(*op, x, y),
            }
        }
        Expr::And(a, b) | Expr::Or(a, b) => logical(
            predicate(a, source),
            predicate(b, source),
            matches!(e, Expr::Or(..)),
        ),
        Expr::Not(a) => predicate(a, source).map(|v| !v),
        Expr::In(a, list) => {
            let value = amount(a, &lookup);
            // A later match can still override an earlier expression error.
            let mut result = Some(false);
            for item in list {
                let eq = match (&**a, item) {
                    (Expr::Term(x), Expr::Term(y)) => direct(Compare::Equal, source(x), source(y)),
                    _ => compare(Compare::Equal, value, amount(item, &lookup)),
                };
                result = logical(result, eq, true);
            }
            result
        }
        _ => unreachable!("checked predicate"),
    }
}

// The substrate's arithmetic tower is finite, unlike XSD lexical validity.
// Comparison and unary plus also admit exact operands outside that tower.
pub(crate) fn plain(l: &Literal) -> bool {
    let dt = l.datatype();
    (dt == xsd::DECIMAL || sparq_core::is_integer_datatype(dt.as_str()))
        && sparq_core::numeric_literal_valid(l.value(), dt.as_str())
}

pub(crate) fn evaluate(op: Op, input: &Term, extra: Option<&Term>) -> Option<Term> {
    if op.cast() {
        return cast(op, input);
    }
    let source = literal(input)?;
    if op == Op::Positive && (as_numeric(source).is_some() || plain(source)) {
        return Some(input.clone());
    }
    let a = as_numeric(source)?;
    let value = match op {
        Op::Negative => a.neg(),
        Op::Abs => a.abs(),
        Op::Round => a.round(),
        Op::Ceil => a.ceil(),
        Op::Floor => a.floor(),
        _ => {
            let b = as_numeric(literal(extra?)?)?;
            let (x, y) = if matches!(op, Op::ReverseSub | Op::ReverseDiv) {
                (b, a)
            } else {
                (a, b)
            };
            x.binop(y, operator(op))?
        }
    };
    Some(result(value, false))
}

pub(crate) fn result(value: Num, canonical: bool) -> Term {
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

fn cast(op: Op, input: &Term) -> Option<Term> {
    if let (Op::CastString, Term::NamedNode(iri)) = (op, input) {
        return Some(Literal::new_simple_literal(iri.as_str()).into());
    }
    let l = literal(input)?;
    let lexical = l.value();
    let string =
        (l.datatype() == xsd::STRING).then(|| lexical.trim_matches([' ', '\t', '\r', '\n']));
    let boolean = boolean(l);
    let number = as_numeric(l);
    let result = match op {
        Op::CastString => {
            let value = match (boolean, number) {
                (Some(b), _) => b.to_string(),
                (_, Some(Num::Dec(d))) => trimmed(d.lexical(), false),
                (_, Some(Num::Float(f))) if f.is_finite() => f.to_string(),
                (_, Some(Num::Double(d))) if d.is_finite() => d.to_string(),
                (_, Some(n)) => n.lexical(),
                _ => lexical.to_owned(),
            };
            Literal::new_simple_literal(value)
        }
        Op::CastBoolean => Literal::from(match (boolean, number) {
            (Some(b), _) => b,
            (_, Some(n)) => !n.is_zero() && !n.is_nan(),
            _ => match string? {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => return None,
            },
        }),
        Op::CastInteger => {
            let value = match (boolean, number) {
                (Some(b), _) => i64::from(b),
                (_, Some(Num::Int(i))) => i,
                (_, Some(Num::Dec(d))) => {
                    i64::try_from(10i128.checked_pow(d.scale).map_or(0, |p| d.mant / p)).ok()?
                }
                (_, Some(n)) => {
                    let lower = i64::MIN as f64;
                    let f = n.f64();
                    if !(lower..-lower).contains(&f) {
                        return None;
                    }
                    f as i64
                }
                _ => string?.parse().ok()?,
            };
            Literal::from(value)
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
            let value = match (boolean, number) {
                (Some(b), _) if decimal => if b { "1.0" } else { "0.0" }.to_owned(),
                (Some(b), _) => if b { "1.0E0" } else { "0E0" }.to_owned(),
                (_, Some(Num::Int(0))) => "0".into(),
                (_, Some(Num::Int(i))) => format!("{i}.0"),
                (_, Some(Num::Dec(d))) => d.lexical(),
                (_, Some(n)) if decimal && !n.f64().is_finite() => return None,
                (_, Some(n)) => plain_float(n.f64()),
                _ if decimal => {
                    let text = string?;
                    // Dec's parser trims Unicode whitespace. XSD permits
                    // only the XML whitespace stripped above.
                    if !sparq_core::numeric_literal_valid(text, dt.as_str()) {
                        return None;
                    }
                    trimmed(Dec::parse_lexical(text)?.lexical(), true)
                }
                _ if string?.parse::<i64>().is_ok() => string?.to_owned(),
                _ if single => {
                    let f = parse_xsd_f32(string?)?;
                    if f.is_finite() {
                        format!("{f:E}")
                    } else {
                        Num::Float(f).lexical()
                    }
                }
                _ => {
                    let f = parse_xsd_f64(string?)?;
                    if f.is_finite() {
                        format!("{f:E}")
                    } else {
                        Num::Double(f).lexical()
                    }
                }
            };
            Literal::new_typed_literal(value, dt)
        }
        _ => unreachable!("numeric or string cast"),
    };
    Some(result.into())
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
    compare(
        op,
        Operand::from_literal(Some(l), false),
        Operand::from_literal(Some(constant), false),
    )
}
