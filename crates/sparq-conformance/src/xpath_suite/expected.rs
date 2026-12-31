//! What a W3C test expects, and whether an answer is that.

use super::translate::{query, Constructors, Variables};
use super::xml::Element;
use oxrdf::{Literal, Term};
use std::cmp::Ordering;

pub(super) enum Expected {
    AllOf(Vec<Expected>),
    AnyOf(Vec<Expected>),
    Not(Box<Expected>),
    /// An error, or a value that SPARQL has no counterpart of: the empty sequence.
    Nothing,
    /// `assert-true`, `assert-false`.
    Boolean(bool),
    /// `assert-string-value`, and whether white space counts.
    Text { text: String, exact: bool },
    /// `assert-eq`: the answer to this query.
    Equal(String),
    /// `assert-type`: the local name of an XSD datatype.
    Type(String),
}

/// Reads the assertion of a test.
pub(super) fn read(element: &Element, variables: &Variables) -> Result<Expected, String> {
    let all = || element.children.iter().map(|c| read(c, variables)).collect::<Result<_, _>>();
    Ok(match element.name.as_str() {
        "all-of" => Expected::AllOf(all()?),
        "any-of" => Expected::AnyOf(all()?),
        "not" => {
            let inner = element.children.first().ok_or("an empty not")?;
            Expected::Not(Box::new(read(inner, variables)?))
        }
        "error" => match element.attribute("code") {
            Some(code) if code.starts_with("XPST") || code.starts_with("XQST") => {
                return Err("a mistake in the syntax of XPath".into());
            }
            _ => Expected::Nothing,
        },
        "assert-empty" => Expected::Nothing,
        "assert-true" => Expected::Boolean(true),
        "assert-false" => Expected::Boolean(false),
        "assert-string-value" => Expected::Text {
            text: element.text.clone(),
            exact: element.attribute("normalize-space") != Some("true"),
        },
        "assert-eq" => {
            let query = query(&element.text, variables, false, Constructors::Literals)?;
            Expected::Equal(query.written(0..0).value)
        }
        "assert-type" => match element.text.trim().strip_prefix("xs:") {
            Some(datatype) if datatype != "untypedAtomic" => Expected::Type(datatype.to_owned()),
            _ => return Err(format!("the assertion of the type {}", element.text.trim())),
        },
        name => return Err(format!("the assertion {name}")),
    })
}

impl Expected {
    /// Whether an error can be right.
    pub(super) fn allows_nothing(&self) -> bool {
        match self {
            Expected::AllOf(all) => all.iter().all(Expected::allows_nothing),
            Expected::AnyOf(any) => any.iter().any(Expected::allows_nothing),
            Expected::Not(inner) => !inner.allows_nothing(),
            other => matches!(other, Expected::Nothing),
        }
    }

    /// Whether `answer` is right; `None` stands for an error. `ask` answers a query.
    pub(super) fn accepts(&self, answer: Option<&Term>, ask: &dyn Fn(&str) -> Option<Term>) -> bool {
        match self {
            Expected::AllOf(all) => return all.iter().all(|e| e.accepts(answer, ask)),
            Expected::AnyOf(any) => return any.iter().any(|e| e.accepts(answer, ask)),
            Expected::Not(inner) => return !inner.accepts(answer, ask),
            Expected::Nothing => return answer.is_none(),
            _ => {}
        }
        let Some(Term::Literal(answer)) = answer else {
            return false;
        };
        let value = Value::of(answer);
        match self {
            Expected::Boolean(b) => value == Value::Boolean(*b),
            Expected::Text { text, exact } => value.is_written(text, *exact),
            Expected::Equal(query) => match ask(query) {
                Some(Term::Literal(expected)) => value.is_equal(&Value::of(&expected)),
                _ => false,
            },
            Expected::Type(datatype) => has_type(answer, datatype),
            _ => false,
        }
    }
}

fn local(datatype: &str) -> &str {
    datatype.strip_prefix("http://www.w3.org/2001/XMLSchema#").unwrap_or(datatype)
}

/// The engine answers `xsd:integer` where XPath may keep a type derived from it.
fn has_type(answer: &Literal, datatype: &str) -> bool {
    let found = local(answer.datatype().as_str());
    found == datatype || (is_integer(found) && is_integer(datatype))
}

fn is_integer(datatype: &str) -> bool {
    matches!(
        datatype,
        "integer" | "int" | "long" | "short" | "byte" | "unsignedInt" | "unsignedLong"
            | "unsignedShort" | "unsignedByte" | "positiveInteger" | "negativeInteger"
            | "nonNegativeInteger" | "nonPositiveInteger"
    )
}

/// The value of a literal, read without the engine.
#[derive(Debug, PartialEq)]
enum Value {
    Boolean(bool),
    /// Sign, digits before the point, digits after it, without needless zeros.
    Decimal(bool, String, String),
    Float(f32),
    Double(f64),
    /// Datatype and lexical form.
    Other(String, String),
}

impl Value {
    fn of(literal: &Literal) -> Value {
        let datatype = local(literal.datatype().as_str()).to_owned();
        let text = literal.value();
        let value = match datatype.as_str() {
            "boolean" => match text {
                "true" | "1" => Some(Value::Boolean(true)),
                "false" | "0" => Some(Value::Boolean(false)),
                _ => None,
            },
            "float" => float(text).map(Value::Float),
            "double" => float(text).map(Value::Double),
            name if name == "decimal" || is_integer(name) => decimal(text),
            _ => None,
        };
        value.unwrap_or_else(|| Value::Other(datatype, text.to_owned()))
    }

    fn is_equal(&self, other: &Value) -> bool {
        fn same<T: PartialOrd>(a: T, b: T) -> bool {
            matches!(a.partial_cmp(&b), Some(Ordering::Equal))
                || (a.partial_cmp(&a).is_none() && b.partial_cmp(&b).is_none())
        }
        match (self, other) {
            (Value::Double(a), b) | (b, Value::Double(a)) => b.double().is_some_and(|b| same(*a, b)),
            (Value::Float(a), b) | (b, Value::Float(a)) => b.float().is_some_and(|b| same(*a, b)),
            (a, b) => a == b,
        }
    }

    fn decimal_text(&self) -> Option<String> {
        match self {
            Value::Decimal(negative, whole, part) => {
                Some(format!("{}{whole}.{part}0", if *negative { "-" } else { "" }))
            }
            _ => None,
        }
    }

    fn double(&self) -> Option<f64> {
        match self {
            Value::Double(d) => Some(*d),
            Value::Float(f) => Some(f64::from(*f)),
            other => other.decimal_text()?.parse().ok(),
        }
    }

    fn float(&self) -> Option<f32> {
        match self {
            Value::Float(f) => Some(*f),
            other => other.decimal_text()?.parse().ok(),
        }
    }

    /// Whether the value is written as `text`. A number may be written in any way: a
    /// result keeps the form that the engine computed, `xsd:string` has tests of its own.
    fn is_written(&self, text: &str, exact: bool) -> bool {
        let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        match self {
            Value::Boolean(b) => text.trim() == b.to_string(),
            Value::Decimal(..) => decimal(text).as_ref() == Some(self),
            Value::Float(a) => float::<f32>(text).is_some_and(|b| {
                a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
            }),
            Value::Double(a) => float::<f64>(text).is_some_and(|b| {
                a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
            }),
            Value::Other(_, found) if exact => found == text,
            Value::Other(_, found) => words(found) == words(text),
        }
    }
}

/// Reads `INF`, `NaN` and numbers. Rust reads `inf` and `infinity` too, XSD doesn't.
fn float<T: std::str::FromStr>(text: &str) -> Option<T> {
    match text.trim() {
        "INF" | "+INF" => "inf",
        "-INF" => "-inf",
        "NaN" => "NaN",
        number if number.contains(['n', 'N', 'i', 'I']) => return None,
        number => number,
    }
    .parse()
    .ok()
}

fn decimal(text: &str) -> Option<Value> {
    let text = text.trim();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let valid = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if !(valid(whole) && valid(part)) || (whole.is_empty() && part.is_empty()) {
        return None;
    }
    let (whole, part) = (whole.trim_start_matches('0'), part.trim_end_matches('0'));
    let zero = whole.is_empty() && part.is_empty();
    let whole = if whole.is_empty() { "0" } else { whole };
    Some(Value::Decimal(negative && !zero, whole.to_owned(), part.to_owned()))
}
