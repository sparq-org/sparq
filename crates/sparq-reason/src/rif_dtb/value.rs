//! Data values: reading a literal, comparing values, membership in a datatype, casting.

use super::temporal::{order, trimmed, Duration, Kind, Moment, Span};
use super::{defined, exact, Datatype, Miss, Step, RDF, XSD};
use crate::n3::Term;
use crate::xsd_facets::integer_facet_bounds;
use sparq_substrate::numeric::{f64_exact_decimal, parse_xsd_f32, parse_xsd_f64, Dec, Num};
use std::borrow::Cow;
use std::cmp::Ordering;

/// A data value.
#[derive(Clone, Debug)]
pub(super) enum Value<'a> {
    /// `xs:integer` and `xs:decimal` with everything derived from them.
    Exact(Dec),
    Float(f32),
    Double(f64),
    Boolean(bool),
    /// `xs:string` and everything derived from it, and `rdf:PlainLiteral` without a tag.
    Text(Cow<'a, str>),
    /// Text with a language tag, which is kept in lower case.
    Tagged(Cow<'a, str>, Cow<'a, str>),
    Uri(Cow<'a, str>),
    Hex(Vec<u8>),
    Base64(Vec<u8>),
    Moment(Moment),
    Duration(Duration),
    Xml(Cow<'a, str>),
}

/// Whitespace collapsed as XML Schema does it.
pub(super) fn collapse(s: &str) -> Cow<'_, str> {
    let space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r');
    let clean = !s.starts_with(space) && !s.ends_with(space) && !s.contains("  ") && !s.contains(['\t', '\n', '\r']);
    if clean {
        return Cow::Borrowed(s);
    }
    Cow::Owned(s.split(space).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" "))
}

/// The value of a numeral of the exact tower.
fn parse_exact(s: &str, integer: bool) -> Step<Dec> {
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    let (digits, dots) = (body.bytes().filter(u8::is_ascii_digit).count(), body.matches('.').count());
    let shape = digits > 0 && dots <= usize::from(!integer) && digits + dots == body.len();
    defined(shape.then_some(()))?;
    decimal(s)
}

/// A decimal numeral, however many zeros end it.
fn decimal(s: &str) -> Step<Dec> {
    let s = if s.contains('.') { s.trim_end_matches('0') } else { s };
    exact(Dec::parse_lexical(s.strip_suffix('.').unwrap_or(s))).map(trimmed)
}

pub(super) fn whole(d: Dec) -> Option<i128> {
    let d = trimmed(d);
    (d.scale == 0).then_some(d.mant)
}

fn in_facets(d: Datatype, n: i128) -> bool {
    integer_facet_bounds(&d.iri())
        .is_none_or(|(min, max)| min.is_none_or(|m| n >= m) && max.is_none_or(|m| n <= m))
}

impl Datatype {
    fn is_integer(self) -> bool {
        self == Datatype::Integer || integer_facet_bounds(&self.iri()).is_some()
    }

    /// Whether the datatype's values are strings, and if so whether `s` is one of them.
    fn admits_text(self, s: &str) -> Option<bool> {
        let words = |s: &str| !s.contains(['\t', '\n', '\r']);
        let token = |s: &str| words(s) && matches!(collapse(s), Cow::Borrowed(_));
        Some(match self {
            Datatype::String | Datatype::PlainLiteral => true,
            Datatype::NormalizedString => words(s),
            Datatype::Token => token(s),
            Datatype::Language => s.split('-').enumerate().all(|(i, part)| {
                (1..=8).contains(&part.len())
                    && part.bytes().all(|b| if i == 0 { b.is_ascii_alphabetic() } else { b.is_ascii_alphanumeric() })
            }),
            Datatype::Name => s.starts_with(name_start) && s.chars().all(name_char),
            Datatype::NcName => !s.contains(':') && s.starts_with(name_start) && s.chars().all(name_char),
            Datatype::NmToken => !s.is_empty() && s.chars().all(name_char),
            _ => return None,
        })
    }
}

/// XML's `NameStartChar`.
pub(super) fn name_start(c: char) -> bool {
    NAME_START.iter().any(|&(a, b)| (a..=b).contains(&c))
}

/// XML's `NameChar`.
pub(super) fn name_char(c: char) -> bool {
    name_start(c) || NAME_MORE.iter().any(|&(a, b)| (a..=b).contains(&c))
}

pub(super) const NAME_START: &[(char, char)] = &[
    (':', ':'),
    ('A', 'Z'),
    ('_', '_'),
    ('a', 'z'),
    ('\u{C0}', '\u{D6}'),
    ('\u{D8}', '\u{F6}'),
    ('\u{F8}', '\u{2FF}'),
    ('\u{370}', '\u{37D}'),
    ('\u{37F}', '\u{1FFF}'),
    ('\u{200C}', '\u{200D}'),
    ('\u{2070}', '\u{218F}'),
    ('\u{2C00}', '\u{2FEF}'),
    ('\u{3001}', '\u{D7FF}'),
    ('\u{F900}', '\u{FDCF}'),
    ('\u{FDF0}', '\u{FFFD}'),
    ('\u{10000}', '\u{EFFFF}'),
];

/// What `NameChar` has besides `NameStartChar`.
pub(super) const NAME_MORE: &[(char, char)] = &[
    ('-', '-'),
    ('.', '.'),
    ('0', '9'),
    ('\u{B7}', '\u{B7}'),
    ('\u{300}', '\u{36F}'),
    ('\u{203F}', '\u{2040}'),
];

/// Decode `xs:base64Binary`, which allows a space between any two characters.
fn decode_base64(s: &str) -> Option<Vec<u8>> {
    let text: String = s.split(' ').collect();
    let body = text.trim_end_matches('=');
    if !text.len().is_multiple_of(4) || text.len() - body.len() > 2 || body.contains(['-', '_']) {
        return None;
    }
    let url: String = body.chars().map(|c| match c { '+' => '-', '/' => '_', c => c }).collect();
    sparq_core::baseenc::base64url_decode(&url).ok()
}

fn encode_base64(bytes: &[u8]) -> String {
    let mut out: String = sparq_core::baseenc::base64url_encode(bytes)
        .chars()
        .map(|c| match c { '-' => '+', '_' => '/', c => c })
        .collect();
    while !out.len().is_multiple_of(4) {
        out.push('=');
    }
    out
}

impl<'a> Value<'a> {
    /// The value of a term. `Ok(None)` for a term that is not a data value; an ill-typed
    /// literal and one of a datatype RIF-DTB does not have are undefined.
    pub(super) fn read(t: &'a Term) -> Step<Option<Value<'a>>> {
        match t {
            Term::Lit(lex, _, Some(tag)) => Ok(Some(Value::tagged(lex.into(), tag.into()))),
            Term::Lit(lex, dt, None) => match Datatype::from_iri(dt) {
                Some(d) => Value::parse(d, lex).map(Some),
                None if dt.strip_prefix(XSD) == Some("duration") => {
                    Duration::parse(Span::Any, lex).map(|d| Some(Value::Duration(d)))
                }
                None => Err(Miss::Undefined),
            },
            // A blank node of the data stands for something unnamed, which may be anything.
            Term::Blank(_) | Term::Var(_) => Err(Miss::Undefined),
            Term::Iri(_) | Term::List(_) | Term::Formula(_) | Term::Triple(_) => Ok(None),
        }
    }

    fn tagged(text: Cow<'a, str>, tag: Cow<'a, str>) -> Value<'a> {
        let lower = !tag.bytes().any(|b| b.is_ascii_uppercase());
        Value::Tagged(text, if lower { tag } else { tag.to_ascii_lowercase().into() })
    }

    /// Both the lexical form and the RIF constructor allow an empty tag for plain text.
    pub(super) fn plain_literal(text: &'a str, tag: &'a str) -> Step<Value<'a>> {
        if tag.is_empty() {
            return Ok(Value::Text(text.into()));
        }
        if Datatype::Language.admits_text(tag) != Some(true) {
            return Err(Miss::Undefined);
        }
        Ok(Value::tagged(text.into(), tag.into()))
    }

    /// The value of a lexical form of `d`.
    fn parse(d: Datatype, s: &'a str) -> Step<Value<'a>> {
        use Datatype as D;
        if let Some(ok) = d.admits_text(s).filter(|_| d != D::PlainLiteral) {
            return defined(ok.then_some(Value::Text(s.into())));
        }
        if d.is_integer() {
            let n = parse_exact(s, true)?;
            return defined(in_facets(d, n.mant).then_some(Value::Exact(n)));
        }
        let moment = |kind| Moment::parse(kind, s).map(Value::Moment);
        match d {
            D::Decimal => parse_exact(s, false).map(Value::Exact),
            D::Float => defined(parse_xsd_f32(s).map(Value::Float)),
            D::Double => defined(parse_xsd_f64(s).map(Value::Double)),
            D::Boolean => match s {
                "true" | "1" => Ok(Value::Boolean(true)),
                "false" | "0" => Ok(Value::Boolean(false)),
                _ => Err(Miss::Undefined),
            },
            D::AnyUri => Ok(Value::Uri(s.into())),
            D::HexBinary => defined(sparq_core::hex::decode(s).map(Value::Hex)),
            D::Base64Binary => defined(decode_base64(s).map(Value::Base64)),
            D::DateTime => moment(Kind::DateTime),
            D::DateTimeStamp => match Moment::parse(Kind::DateTime, s)? {
                m if m.zone.is_some() => Ok(Value::Moment(m)),
                _ => Err(Miss::Undefined),
            },
            D::Date => moment(Kind::Date),
            D::Time => moment(Kind::Time),
            D::YearMonthDuration => Duration::parse(Span::YearMonth, s).map(Value::Duration),
            D::DayTimeDuration => Duration::parse(Span::DayTime, s).map(Value::Duration),
            // `text@tag`, with an empty tag for a plain string.
            D::PlainLiteral => {
                let (text, tag) = defined(s.rsplit_once('@'))?;
                Value::plain_literal(text, tag)
            }
            D::XmlLiteral => match canonical_xml(s) {
                Some(true) => Ok(Value::Xml(s.into())),
                _ => Err(Miss::Undefined),
            },
            _ => unreachable!("integers and strings are read above"),
        }
    }

    /// Whether both are one value.
    fn same(&self, o: &Value) -> bool {
        match (self, o) {
            (Value::Exact(a), Value::Exact(b)) => order(*a, *b) == Ordering::Equal,
            // One NaN, and a zero of each sign.
            (Value::Float(a), Value::Float(b)) => a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
            (Value::Double(a), Value::Double(b)) => a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
            (Value::Boolean(a), Value::Boolean(b)) => a == b,
            (Value::Text(a), Value::Text(b)) | (Value::Uri(a), Value::Uri(b)) | (Value::Xml(a), Value::Xml(b)) => a == b,
            (Value::Tagged(a, x), Value::Tagged(b, y)) => a == b && x == y,
            (Value::Hex(a), Value::Hex(b)) | (Value::Base64(a), Value::Base64(b)) => a == b,
            (Value::Moment(a), Value::Moment(b)) => a.same(*b),
            (Value::Duration(a), Value::Duration(b)) => a.same(*b),
            // The value spaces of different primitive datatypes have nothing in common.
            _ => false,
        }
    }

    /// Whether `d` has this value.
    pub(super) fn is_a(&self, d: Datatype) -> bool {
        use Datatype as D;
        match self {
            Value::Exact(n) => {
                d == D::Decimal || (d.is_integer() && whole(*n).is_some_and(|n| in_facets(d, n)))
            }
            Value::Float(_) => d == D::Float,
            Value::Double(_) => d == D::Double,
            Value::Boolean(_) => d == D::Boolean,
            Value::Text(s) => d.admits_text(s) == Some(true),
            Value::Tagged(..) => d == D::PlainLiteral,
            Value::Uri(_) => d == D::AnyUri,
            Value::Hex(_) => d == D::HexBinary,
            Value::Base64(_) => d == D::Base64Binary,
            Value::Moment(m) => match m.kind {
                Kind::DateTime => d == D::DateTime || (d == D::DateTimeStamp && m.zone.is_some()),
                Kind::Date => d == D::Date,
                Kind::Time => d == D::Time,
            },
            Value::Duration(x) => {
                (d == D::YearMonthDuration && x.is_year_month()) || (d == D::DayTimeDuration && x.is_day_time())
            }
            Value::Xml(_) => d == D::XmlLiteral,
        }
    }

    /// The number, for the operations over all four numeric types.
    pub(super) fn num(&self) -> Option<Num> {
        match self {
            Value::Exact(d) => Some(Num::Dec(*d)),
            Value::Float(f) => Some(Num::Float(*f)),
            Value::Double(f) => Some(Num::Double(*f)),
            _ => None,
        }
    }

    /// The canonical term of the value.
    pub(super) fn term(self) -> Step<Term> {
        let d = match &self {
            Value::Tagged(..) => {
                let Value::Tagged(text, tag) = self else { unreachable!() };
                return Ok(Term::Lit(text.into_owned(), format!("{RDF}langString"), Some(tag.into_owned())));
            }
            Value::Exact(n) if whole(*n).is_some() => Datatype::Integer,
            Value::Exact(_) => Datatype::Decimal,
            Value::Float(_) => Datatype::Float,
            Value::Double(_) => Datatype::Double,
            Value::Boolean(_) => Datatype::Boolean,
            Value::Text(_) => Datatype::String,
            Value::Uri(_) => Datatype::AnyUri,
            Value::Hex(_) => Datatype::HexBinary,
            Value::Base64(_) => Datatype::Base64Binary,
            Value::Moment(m) => match m.kind {
                Kind::DateTime => Datatype::DateTime,
                Kind::Date => Datatype::Date,
                Kind::Time => Datatype::Time,
            },
            Value::Duration(x) if x.is_day_time() => Datatype::DayTimeDuration,
            Value::Duration(x) if x.is_year_month() => Datatype::YearMonthDuration,
            Value::Duration(_) => return Err(Miss::Undefined),
            Value::Xml(_) => Datatype::XmlLiteral,
        };
        let lex = match &self {
            // Floats in XML Schema's canonical form, not the shorter one of casts.
            Value::Float(_) | Value::Double(_) => defined(self.num())?.canonical_lexical(),
            _ => self.lexical()?.into_owned(),
        };
        Ok(Term::Lit(lex, d.iri(), None))
    }

    /// The value cast to `xs:string`, as XPath does it.
    pub(super) fn into_text(self) -> Step<Cow<'a, str>> {
        // The empty duration is one value of both datatypes, and XPath writes it as `P0M` or
        // as `PT0S` depending on the datatype.
        if matches!(&self, Value::Duration(d) if d.is_day_time() && d.is_year_month()) {
            return Err(Miss::Undefined);
        }
        self.lexical()
    }

    fn lexical(self) -> Step<Cow<'a, str>> {
        Ok(match self {
            Value::Text(s) | Value::Uri(s) | Value::Xml(s) => s,
            Value::Exact(d) => trimmed(d).lexical().into(),
            Value::Float(f) => float_text(f64::from(f), Num::Float(f)).into(),
            Value::Double(f) => float_text(f, Num::Double(f)).into(),
            Value::Boolean(b) => (if b { "true" } else { "false" }).into(),
            Value::Hex(b) => {
                let mut out = String::new();
                sparq_core::hex::encode_into(&b, true, &mut out);
                out.into()
            }
            Value::Base64(b) => encode_base64(&b).into(),
            Value::Moment(m) => m.lexical()?.into(),
            Value::Duration(d) => {
                d.lexical(if d.is_day_time() { Span::DayTime } else { Span::YearMonth })?.into()
            }
            Value::Tagged(..) => return Err(Miss::Undefined),
        })
    }

    /// The value cast to `d`: the casts of XPath, and those RIF-DTB adds for
    /// `rdf:PlainLiteral` and `rdf:XMLLiteral`.
    pub(super) fn cast(self, d: Datatype) -> Step<Value<'a>> {
        use Datatype as D;
        // A value already in the datatype is its own cast.
        if self.is_a(d) {
            return Ok(self);
        }
        let number = |n: Dec| -> Step<Value<'a>> {
            if !d.is_integer() {
                return Ok(Value::Exact(trimmed(n)));
            }
            let n = truncate(n);
            defined(in_facets(d, n.mant).then_some(Value::Exact(n)))
        };
        if let Value::Text(s) = &self {
            return match d {
                D::NormalizedString => Ok(Value::Text(s.replace(['\t', '\n', '\r'], " ").into())),
                D::XmlLiteral => {
                    defined((canonical_xml(s) == Some(true)).then_some(()))?;
                    Ok(Value::Xml(s.clone()))
                }
                _ => {
                    let text = collapse(s).into_owned();
                    Value::parse(d, &text).map(Value::into_owned)
                }
            };
        }
        if d.admits_text("").is_some() {
            let xml = matches!(self, Value::Xml(_));
            defined((!xml || d == D::String).then_some(()))?;
            return Value::Text(self.into_text()?).cast(d);
        }
        match (self, d) {
            (Value::Exact(n), _) if d == D::Decimal || d.is_integer() => number(n),
            (Value::Exact(n), D::Float) => Ok(Value::Float(n.f32())),
            (Value::Exact(n), D::Double) => Ok(Value::Double(n.f64())),
            (Value::Exact(n), D::Boolean) => Ok(Value::Boolean(n.mant != 0)),
            (Value::Float(f), D::Double) => Ok(Value::Double(f64::from(f))),
            (Value::Double(f), D::Float) => Ok(Value::Float(f as f32)),
            (Value::Float(f), _) if d.is_integer() => number(float_exact(f64::from(f).trunc())?),
            (Value::Double(f), _) if d.is_integer() => number(float_exact(f.trunc())?),
            (Value::Float(f), D::Decimal) => number(float_exact(f64::from(f))?),
            (Value::Double(f), D::Decimal) => number(float_exact(f)?),
            (Value::Float(f), D::Boolean) => Ok(Value::Boolean(f != 0.0 && !f.is_nan())),
            (Value::Double(f), D::Boolean) => Ok(Value::Boolean(f != 0.0 && !f.is_nan())),
            (Value::Boolean(b), _) if d == D::Decimal || d.is_integer() => {
                number(Dec { mant: i128::from(b), scale: 0 })
            }
            (Value::Boolean(b), D::Float) => Ok(Value::Float(f32::from(u8::from(b)))),
            (Value::Boolean(b), D::Double) => Ok(Value::Double(f64::from(u8::from(b)))),
            (Value::Hex(b), D::Base64Binary) => Ok(Value::Base64(b)),
            (Value::Base64(b), D::HexBinary) => Ok(Value::Hex(b)),
            (Value::Moment(m), D::DateTime) => m.cast(Kind::DateTime).map(Value::Moment),
            (Value::Moment(m), D::DateTimeStamp) if m.zone.is_some() => m.cast(Kind::DateTime).map(Value::Moment),
            (Value::Moment(m), D::Date) => m.cast(Kind::Date).map(Value::Moment),
            (Value::Moment(m), D::Time) => match m.kind {
                Kind::DateTime => m.cast(Kind::Time).map(Value::Moment),
                _ => Err(Miss::Undefined),
            },
            (Value::Duration(x), D::YearMonthDuration) => {
                Ok(Value::Duration(Duration { months: x.months, seconds: Dec { mant: 0, scale: 0 } }))
            }
            (Value::Duration(x), D::DayTimeDuration) => Ok(Value::Duration(Duration { months: 0, ..x })),
            _ => Err(Miss::Undefined),
        }
    }

    fn into_owned(self) -> Value<'static> {
        let own = |s: Cow<str>| Cow::Owned(s.into_owned());
        match self {
            Value::Exact(d) => Value::Exact(d),
            Value::Float(f) => Value::Float(f),
            Value::Double(f) => Value::Double(f),
            Value::Boolean(b) => Value::Boolean(b),
            Value::Text(s) => Value::Text(own(s)),
            Value::Tagged(s, t) => Value::Tagged(own(s), own(t)),
            Value::Uri(s) => Value::Uri(own(s)),
            Value::Hex(b) => Value::Hex(b),
            Value::Base64(b) => Value::Base64(b),
            Value::Moment(m) => Value::Moment(m),
            Value::Duration(d) => Value::Duration(d),
            Value::Xml(s) => Value::Xml(own(s)),
        }
    }
}

/// `d` without its fraction.
pub(super) fn truncate(d: Dec) -> Dec {
    match 10i128.checked_pow(d.scale) {
        Some(p) => Dec { mant: d.mant / p, scale: 0 },
        None => Dec { mant: 0, scale: 0 },
    }
}

/// The exact number a finite float is.
fn float_exact(f: f64) -> Step<Dec> {
    defined(f.is_finite().then_some(()))?;
    decimal(&exact(f64_exact_decimal(f))?)
}

/// XPath's cast of a float to a string: plain digits between a millionth and a million.
fn float_text(size: f64, n: Num) -> String {
    let size = size.abs();
    if !(1e-6..1e6).contains(&size) {
        return if size == 0.0 || !size.is_finite() { n.lexical() } else { n.canonical_lexical() };
    }
    match n {
        // Rust writes the shortest digits that name the same float, without an exponent.
        Num::Float(f) => f.to_string(),
        n => n.f64().to_string(),
    }
}

/// Whether two ground terms are one value, or the same IRI, list or formula. Distinct IRIs
/// count as distinct: RIF-Core has no conclusion that could equate them.
pub(crate) fn same(a: &Term, b: &Term) -> Step<bool> {
    if a == b {
        return Ok(true);
    }
    match (a, b) {
        (Term::List(xs), Term::List(ys)) => {
            if xs.len() != ys.len() {
                return Ok(false);
            }
            for (x, y) in xs.iter().zip(ys) {
                if !same(x, y)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        // Formulas with other names for their variables may be one.
        (Term::Formula(_) | Term::Triple(_), _) | (_, Term::Formula(_) | Term::Triple(_)) => Err(Miss::Undefined),
        _ => match (Value::read(a)?, Value::read(b)?) {
            (Some(x), Some(y)) => Ok(x.same(&y)),
            _ => Ok(false),
        },
    }
}

/// One term for all the ways to write a value.
pub(crate) fn canonical(t: &Term) -> Step<Term> {
    match t {
        Term::List(items) => items.iter().map(canonical).collect::<Step<_>>().map(Term::List),
        Term::Iri(_) => Ok(t.clone()),
        _ => defined(Value::read(t)?)?.term(),
    }
}

/// Whether `s` is content in exclusive canonical XML, for content of elements with at most
/// one attribute each, text and character references. `None` for anything beyond that:
/// namespaces, several attributes, comments and processing instructions.
fn canonical_xml(s: &str) -> Option<bool> {
    let mut open: Vec<&str> = Vec::new();
    let mut rest = s;
    while !rest.is_empty() {
        let Some(tag) = rest.strip_prefix('<') else {
            let end = rest.find('<').unwrap_or(rest.len());
            if !canonical_text(&rest[..end], false) {
                return Some(false);
            }
            rest = &rest[end..];
            continue;
        };
        if tag.starts_with(['!', '?']) {
            // A CDATA section is never canonical; the others may be.
            return if tag.starts_with("![CDATA[") { Some(false) } else { None };
        }
        // The value of an attribute may have a `>`.
        let mut quoted = false;
        let end = tag.find(|c| {
            quoted ^= c == '"';
            c == '>' && !quoted
        })?;
        rest = &tag[end + 1..];
        let tag = &tag[..end];
        if let Some(name) = tag.strip_prefix('/') {
            if open.pop() != Some(name) {
                return Some(false);
            }
            continue;
        }
        // `<a/>` is written `<a></a>`.
        if tag.ends_with('/') {
            return Some(false);
        }
        let (name, attribute) = match tag.split_once(' ') {
            Some((name, attribute)) => (name, Some(attribute)),
            None => (tag, None),
        };
        if name.contains(':') {
            return None;
        }
        if !Datatype::NcName.admits_text(name)? {
            return Some(false);
        }
        if let Some(attribute) = attribute {
            let (key, value) = attribute.split_once("=\"")?;
            let value = value.strip_suffix('"')?;
            if key.contains(':') || key == "xmlns" || value.contains('"') {
                return None;
            }
            if !Datatype::NcName.admits_text(key)? || !canonical_text(value, true) {
                return Some(false);
            }
        }
        open.push(name);
    }
    Some(open.is_empty())
}

/// Whether text of an element or an attribute is escaped as canonical XML writes it.
fn canonical_text(s: &str, attribute: bool) -> bool {
    let references: &[&str] = if attribute {
        &["amp;", "lt;", "quot;", "#x9;", "#xA;", "#xD;"]
    } else {
        &["amp;", "lt;", "gt;", "#xD;"]
    };
    let plain = |c: char| match c {
        '\r' | '<' => false,
        '\t' | '\n' => !attribute,
        '>' => attribute,
        '"' => !attribute,
        c => c >= ' ' && !matches!(c, '\u{FFFE}' | '\u{FFFF}'),
    };
    let mut parts = s.split('&');
    parts.next().is_some_and(|t| t.chars().all(plain))
        && parts.all(|t| {
            references.iter().any(|r| t.strip_prefix(r).is_some_and(|t| t.chars().all(plain)))
        })
}
