//! The OWL 2 datatype map (OWL 2 Structural Specification §4): which datatypes exist, their
//! lexical spaces, their value spaces, and which constraining facets apply to each.
//!
//! [`parse_value`] maps a literal to its data value (or reports it ill-typed), and
//! [`in_value_space`] decides membership of a value in a datatype's value space. Values are
//! exact: integers and decimals are rationals over `i128`, so `"1.0"^^xsd:decimal` and
//! `"1"^^xsd:integer` are the same value, as the specification requires. A literal whose value
//! does not fit (an integer beyond `i128`) is reported as [`ValueError::Unsupported`], never
//! approximated.

use std::cmp::Ordering;

mod temporal;
pub use temporal::TemporalValue;

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const OWL: &str = "http://www.w3.org/2002/07/owl#";

/// A datatype of the OWL 2 map or its opt-in temporal extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[allow(missing_docs)]
pub enum Builtin {
    RdfsLiteral,
    // numbers
    OwlReal,
    OwlRational,
    Decimal,
    Integer,
    NonNegativeInteger,
    NonPositiveInteger,
    PositiveInteger,
    NegativeInteger,
    Long,
    Int,
    Short,
    Byte,
    UnsignedLong,
    UnsignedInt,
    UnsignedShort,
    UnsignedByte,
    Double,
    Float,
    // strings
    PlainLiteral,
    LangString,
    String,
    NormalizedString,
    Token,
    Language,
    Name,
    NcName,
    NmToken,
    // other
    Boolean,
    HexBinary,
    Base64Binary,
    AnyUri,
    DateTime,
    DateTimeStamp,
    XmlLiteral,
    Date,
    Time,
    GYear,
    GYearMonth,
    Duration,
}

const BUILTINS: &[(&str, &str, Builtin)] = &[
    (RDFS, "Literal", Builtin::RdfsLiteral),
    (OWL, "real", Builtin::OwlReal),
    (OWL, "rational", Builtin::OwlRational),
    (XSD, "decimal", Builtin::Decimal),
    (XSD, "integer", Builtin::Integer),
    (XSD, "nonNegativeInteger", Builtin::NonNegativeInteger),
    (XSD, "nonPositiveInteger", Builtin::NonPositiveInteger),
    (XSD, "positiveInteger", Builtin::PositiveInteger),
    (XSD, "negativeInteger", Builtin::NegativeInteger),
    (XSD, "long", Builtin::Long),
    (XSD, "int", Builtin::Int),
    (XSD, "short", Builtin::Short),
    (XSD, "byte", Builtin::Byte),
    (XSD, "unsignedLong", Builtin::UnsignedLong),
    (XSD, "unsignedInt", Builtin::UnsignedInt),
    (XSD, "unsignedShort", Builtin::UnsignedShort),
    (XSD, "unsignedByte", Builtin::UnsignedByte),
    (XSD, "double", Builtin::Double),
    (XSD, "float", Builtin::Float),
    (RDF, "PlainLiteral", Builtin::PlainLiteral),
    (RDF, "langString", Builtin::LangString),
    (XSD, "string", Builtin::String),
    (XSD, "normalizedString", Builtin::NormalizedString),
    (XSD, "token", Builtin::Token),
    (XSD, "language", Builtin::Language),
    (XSD, "Name", Builtin::Name),
    (XSD, "NCName", Builtin::NcName),
    (XSD, "NMTOKEN", Builtin::NmToken),
    (XSD, "boolean", Builtin::Boolean),
    (XSD, "hexBinary", Builtin::HexBinary),
    (XSD, "base64Binary", Builtin::Base64Binary),
    (XSD, "anyURI", Builtin::AnyUri),
    (XSD, "dateTime", Builtin::DateTime),
    (XSD, "dateTimeStamp", Builtin::DateTimeStamp),
    (RDF, "XMLLiteral", Builtin::XmlLiteral),
];

/// The datatypes available to the reasoner. The profile checker always uses the OWL 2 map.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DatatypeMap {
    /// The standard OWL 2 datatype map.
    #[default]
    Owl2,
    /// Also recognise xsd:date, xsd:time, xsd:gYear, xsd:gYearMonth and xsd:duration.
    /// Their named ranges and literals are supported. Facet restrictions on them are undecided.
    Extended,
}

const TEMPORAL: &[(&str, Builtin)] = &[
    ("date", Builtin::Date),
    ("time", Builtin::Time),
    ("gYear", Builtin::GYear),
    ("gYearMonth", Builtin::GYearMonth),
    ("duration", Builtin::Duration),
];

pub(crate) const TEMPORAL_SORTS: usize = TEMPORAL.len();

impl DatatypeMap {
    /// The datatype named by `iri`, if recognised by this map.
    #[must_use]
    pub fn builtin(self, iri: &str) -> Option<Builtin> {
        if self == Self::Extended {
            if let Some(local) = iri.strip_prefix(XSD) {
                if let Some((_, b)) = TEMPORAL.iter().find(|(name, _)| *name == local) {
                    return Some(*b);
                }
            }
        }
        builtin(iri)
    }

    /// Resolve a literal using this map. See [`parse_value`] for error meanings.
    ///
    /// # Errors
    /// Unknown datatype, ill-typed literal or a value outside the supported representation.
    pub fn parse_value(
        self,
        lex: &str,
        datatype: &str,
        lang: Option<&str>,
    ) -> Result<Value, ValueError> {
        let b = self.builtin(datatype).ok_or(ValueError::UnknownDatatype)?;
        parse_builtin(lex, b, lang)
    }
}

/// The datatype-map datatype named by `iri`, if any.
#[must_use]
pub fn builtin(iri: &str) -> Option<Builtin> {
    BUILTINS
        .iter()
        .find(|(ns, local, _)| {
            iri.len() == ns.len() + local.len() && iri.starts_with(ns) && iri.ends_with(local)
        })
        .map(|&(_, _, b)| b)
}

/// The IRI of a datatype-map datatype.
#[must_use]
pub fn builtin_iri(b: Builtin) -> String {
    if let Some((local, _)) = TEMPORAL.iter().find(|(_, x)| *x == b) {
        return format!("{XSD}{local}");
    }
    let (ns, local, _) = BUILTINS
        .iter()
        .find(|(_, _, x)| *x == b)
        .expect("every builtin is listed");
    format!("{ns}{local}")
}

/// `true` when `iri` names a datatype of the OWL 2 datatype map (including `rdfs:Literal`).
#[must_use]
pub fn is_datatype_map_iri(iri: &str) -> bool {
    builtin(iri).is_some()
}

/// A constraining facet (OWL 2 Structural Specification §4, Table 3 and the per-datatype
/// sections).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[allow(missing_docs)]
pub enum Facet {
    MinInclusive,
    MaxInclusive,
    MinExclusive,
    MaxExclusive,
    Length,
    MinLength,
    MaxLength,
    Pattern,
    LangRange,
}

/// The facet named by `iri`, if any.
#[must_use]
pub fn facet(iri: &str) -> Option<Facet> {
    if iri == format!("{RDF}langRange") {
        return Some(Facet::LangRange);
    }
    let local = iri.strip_prefix(XSD)?;
    Some(match local {
        "minInclusive" => Facet::MinInclusive,
        "maxInclusive" => Facet::MaxInclusive,
        "minExclusive" => Facet::MinExclusive,
        "maxExclusive" => Facet::MaxExclusive,
        "length" => Facet::Length,
        "minLength" => Facet::MinLength,
        "maxLength" => Facet::MaxLength,
        "pattern" => Facet::Pattern,
        _ => return None,
    })
}

/// `true` for an XSD facet IRI (`xsd:minInclusive`, … — also the facets OWL 2 does not use,
/// such as `xsd:totalDigits`, which are still not user properties).
#[must_use]
pub fn is_facet_iri(iri: &str) -> bool {
    facet(iri).is_some()
        || iri.strip_prefix(XSD).is_some_and(|l| {
            matches!(
                l,
                "totalDigits"
                    | "fractionDigits"
                    | "whiteSpace"
                    | "enumeration"
                    | "assertion"
                    | "explicitTimezone"
            )
        })
}

/// The value-space family of a datatype. Families are pairwise disjoint (OWL 2 §4: the
/// numeric, string, boolean, binary, IRI, time and XML value spaces share no values;
/// `xsd:double` and `xsd:float` are disjoint from the reals and from each other).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[allow(missing_docs)]
pub enum Family {
    Real,
    Double,
    Float,
    /// Strings without a language tag.
    String,
    /// Strings with a language tag.
    LangString,
    Boolean,
    HexBinary,
    Base64Binary,
    AnyUri,
    DateTime,
    XmlLiteral,
    Date,
    Time,
    GYear,
    GYearMonth,
    Duration,
}

impl Builtin {
    pub(crate) fn temporal_sort(self) -> Option<usize> {
        TEMPORAL.iter().position(|(_, b)| *b == self)
    }

    /// The families whose values this datatype's value space contains (one family for every
    /// datatype but `rdfs:Literal` and `rdf:PlainLiteral`).
    #[must_use]
    pub fn families(self) -> &'static [Family] {
        use Builtin::*;
        match self {
            RdfsLiteral => &[
                Family::Real,
                Family::Double,
                Family::Float,
                Family::String,
                Family::LangString,
                Family::Boolean,
                Family::HexBinary,
                Family::Base64Binary,
                Family::AnyUri,
                Family::DateTime,
                Family::XmlLiteral,
                Family::Date,
                Family::Time,
                Family::GYear,
                Family::GYearMonth,
                Family::Duration,
            ],
            OwlReal | OwlRational | Decimal | Integer | NonNegativeInteger | NonPositiveInteger
            | PositiveInteger | NegativeInteger | Long | Int | Short | Byte | UnsignedLong
            | UnsignedInt | UnsignedShort | UnsignedByte => &[Family::Real],
            Double => &[Family::Double],
            Float => &[Family::Float],
            PlainLiteral => &[Family::String, Family::LangString],
            LangString => &[Family::LangString],
            String | NormalizedString | Token | Language | Name | NcName | NmToken => {
                &[Family::String]
            }
            Boolean => &[Family::Boolean],
            HexBinary => &[Family::HexBinary],
            Base64Binary => &[Family::Base64Binary],
            AnyUri => &[Family::AnyUri],
            DateTime | DateTimeStamp => &[Family::DateTime],
            XmlLiteral => &[Family::XmlLiteral],
            Date => &[Family::Date],
            Time => &[Family::Time],
            GYear => &[Family::GYear],
            GYearMonth => &[Family::GYearMonth],
            Duration => &[Family::Duration],
        }
    }

    /// The facets OWL 2 allows on this datatype.
    #[must_use]
    pub fn allowed_facets(self) -> &'static [Facet] {
        use Builtin::*;
        const ORDER: &[Facet] = &[
            Facet::MinInclusive,
            Facet::MaxInclusive,
            Facet::MinExclusive,
            Facet::MaxExclusive,
        ];
        const LENGTH: &[Facet] = &[
            Facet::Length,
            Facet::MinLength,
            Facet::MaxLength,
            Facet::Pattern,
        ];
        // OWL 2 §4.5: the binary types take the length facets only.
        const BINARY: &[Facet] = &[Facet::Length, Facet::MinLength, Facet::MaxLength];
        const PLAIN: &[Facet] = &[
            Facet::Length,
            Facet::MinLength,
            Facet::MaxLength,
            Facet::Pattern,
            Facet::LangRange,
        ];
        match self {
            OwlReal | OwlRational | Decimal | Integer | NonNegativeInteger | NonPositiveInteger
            | PositiveInteger | NegativeInteger | Long | Int | Short | Byte | UnsignedLong
            | UnsignedInt | UnsignedShort | UnsignedByte | Double | Float | DateTime
            | DateTimeStamp => ORDER,
            String | NormalizedString | Token | Language | Name | NcName | NmToken | AnyUri => {
                LENGTH
            }
            HexBinary | Base64Binary => BINARY,
            PlainLiteral => PLAIN,
            RdfsLiteral | LangString | Boolean | XmlLiteral | Date | Time | GYear | GYearMonth
            | Duration => &[],
        }
    }
}

// -------------------------------------------------------------------------------------------
// exact rationals
// -------------------------------------------------------------------------------------------

/// An exact rational `num / den` with `den > 0`, `gcd(num, den) == 1` and
/// `num != i128::MIN` (so negation, floor, ceiling and comparison never overflow).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rational {
    /// Numerator.
    pub num: i128,
    /// Denominator (positive).
    pub den: i128,
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

impl Rational {
    /// `num / den`, normalised; `None` when `den == 0` or either part is `i128::MIN` (outside
    /// the represented range).
    #[must_use]
    pub fn new(num: i128, den: i128) -> Option<Rational> {
        if den == 0 || num == i128::MIN || den == i128::MIN {
            return None;
        }
        let g = gcd(num, den).max(1);
        let (mut n, mut d) = (num / g, den / g);
        if d < 0 {
            n = n.checked_neg()?;
            d = d.checked_neg()?;
        }
        Some(Rational { num: n, den: d })
    }

    /// The integer `n`; `None` for `i128::MIN` (outside the represented range).
    #[must_use]
    pub fn int(n: i128) -> Option<Rational> {
        (n != i128::MIN).then_some(Rational { num: n, den: 1 })
    }

    /// `true` when the value is an integer.
    #[must_use]
    pub fn is_integer(&self) -> bool {
        self.den == 1
    }

    /// `true` when the value has a finite decimal expansion (the denominator has no prime
    /// factors other than 2 and 5).
    #[must_use]
    pub fn is_decimal(&self) -> bool {
        let mut d = self.den;
        while d % 2 == 0 {
            d /= 2;
        }
        while d % 5 == 0 {
            d /= 5;
        }
        d == 1
    }

    /// The largest integer `≤ self`.
    #[must_use]
    pub fn floor(&self) -> i128 {
        self.num.div_euclid(self.den)
    }

    /// The smallest integer `≥ self`.
    #[must_use]
    pub fn ceil(&self) -> i128 {
        // `num != i128::MIN`, so `-num` and the negated quotient are in range.
        -(-self.num).div_euclid(self.den)
    }
}

impl PartialOrd for Rational {
    fn partial_cmp(&self, other: &Rational) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Rational {
    fn cmp(&self, other: &Rational) -> Ordering {
        // Compare a/b with c/d without overflow: compare floors, then remainders.
        let (fa, fb) = (self.floor(), other.floor());
        if fa != fb {
            return fa.cmp(&fb);
        }
        // Same integer part: compare the fractional parts ra/b and rc/d in [0, 1).
        let ra = self.num.rem_euclid(self.den);
        let rc = other.num.rem_euclid(other.den);
        frac_cmp(ra, self.den, rc, other.den)
    }
}

/// Exact comparison of `a/b` and `c/d` with `0 ≤ a < b` and `0 ≤ c < d`, by continued
/// fractions: no product is formed, so nothing overflows.
fn frac_cmp(mut a: i128, mut b: i128, mut c: i128, mut d: i128) -> Ordering {
    let mut flipped = false;
    loop {
        let out = match (a == 0, c == 0) {
            (true, true) => Some(Ordering::Equal),
            (true, false) => Some(Ordering::Less),
            (false, true) => Some(Ordering::Greater),
            (false, false) => None,
        };
        if let Some(o) = out {
            return if flipped { o.reverse() } else { o };
        }
        // a/b vs c/d  ⇔  reversed(b/a vs d/c); compare the integer parts, then recurse on the
        // fractional remainders.
        let (qa, qc) = (b / a, d / c);
        flipped = !flipped;
        if qa != qc {
            let o = qa.cmp(&qc);
            return if flipped { o.reverse() } else { o };
        }
        (a, b, c, d) = (b % a, a, d % c, c);
    }
}

// -------------------------------------------------------------------------------------------
// values
// -------------------------------------------------------------------------------------------

/// A time instant or local date-time: the seconds since 0001-01-01T00:00:00 of the local
/// (or UTC-normalised) time, exact to the parsed precision, and the timezone offset in minutes
/// when one was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DateTimeValue {
    /// Seconds (UTC-normalised when `tz` is present).
    pub seconds: RationalKey,
    /// `Some(offset)` for a timezoned value.
    pub tz: Option<i16>,
}

/// A totally ordered key wrapper for [`Rational`] (derives the ordering of the rational).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RationalKey(pub Rational);

impl PartialOrd for RationalKey {
    fn partial_cmp(&self, other: &RationalKey) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RationalKey {
    fn cmp(&self, other: &RationalKey) -> Ordering {
        self.0.cmp(&other.0)
    }
}

/// A data value of the OWL 2 datatype map. Values from different families are never equal.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Value {
    /// A real number (owl:real and every numeric XSD type but double/float), exact.
    Real(RationalKey),
    /// An `xsd:double`, by its bits (NaN canonicalised; +0 and -0 distinct).
    Double(u64),
    /// An `xsd:float`, by its bits (NaN canonicalised; +0 and -0 distinct).
    Float(u32),
    /// A string without a language tag.
    String(String),
    /// A string with a (lower-cased) language tag.
    LangString(String, String),
    /// A boolean.
    Boolean(bool),
    /// An `xsd:hexBinary` octet sequence.
    HexBinary(Vec<u8>),
    /// An `xsd:base64Binary` octet sequence.
    Base64Binary(Vec<u8>),
    /// An `xsd:anyURI`.
    AnyUri(String),
    /// An `xsd:dateTime` / `xsd:dateTimeStamp`.
    DateTime(DateTimeValue),
    /// A value in one of the five opt-in XSD temporal datatypes.
    Temporal(TemporalValue),
    /// An `rdf:XMLLiteral`, by its lexical form.
    XmlLiteral(String),
}

impl Value {
    /// The family the value belongs to.
    #[must_use]
    pub fn family(&self) -> Family {
        match self {
            Value::Real(_) => Family::Real,
            Value::Double(_) => Family::Double,
            Value::Float(_) => Family::Float,
            Value::String(_) => Family::String,
            Value::LangString(..) => Family::LangString,
            Value::Boolean(_) => Family::Boolean,
            Value::HexBinary(_) => Family::HexBinary,
            Value::Base64Binary(_) => Family::Base64Binary,
            Value::AnyUri(_) => Family::AnyUri,
            Value::DateTime(_) => Family::DateTime,
            Value::Temporal(v) => v.datatype().families()[0],
            Value::XmlLiteral(_) => Family::XmlLiteral,
        }
    }
}

/// Why a literal has no value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValueError {
    /// The lexical form is not in the datatype's lexical space (an ill-typed literal).
    IllTyped,
    /// The datatype is not in the OWL 2 datatype map (a user datatype, or one OWL 2 does not
    /// support such as `xsd:date`).
    UnknownDatatype,
    /// Valid, but outside what this implementation represents exactly.
    Unsupported,
}

fn collapse(s: &str) -> String {
    s.split([' ', '\t', '\n', '\r'])
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn replace_ws(s: &str) -> String {
    s.chars()
        .map(|c| {
            if matches!(c, '\t' | '\n' | '\r') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// Parses an XSD integer after whitespace collapse. Returns `None` for invalid syntax
/// or a magnitude above `i128::MAX`, including `i128::MIN`.
#[must_use]
pub fn parse_integer(lex: &str) -> Option<i128> {
    let s = collapse(lex);
    let (neg, digits) = match s.as_bytes().first() {
        Some(b'+') => (false, &s[1..]),
        Some(b'-') => (true, &s[1..]),
        _ => (false, s.as_str()),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut v: i128 = 0;
    for b in digits.bytes() {
        v = v.checked_mul(10)?.checked_add(i128::from(b - b'0'))?;
    }
    Some(if neg { -v } else { v })
}

/// `Err(IllTyped)` when not an integer lexical form, `Err(Unsupported)` when out of `i128`.
fn integer_value(lex: &str) -> Result<i128, ValueError> {
    let s = collapse(lex);
    let body = s.strip_prefix(['+', '-']).unwrap_or(&s);
    if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ValueError::IllTyped);
    }
    parse_integer(&s).ok_or(ValueError::Unsupported)
}

fn decimal_value(lex: &str) -> Result<Rational, ValueError> {
    let s = collapse(lex);
    let (neg, body) = match s.as_bytes().first() {
        Some(b'+') => (false, &s[1..]),
        Some(b'-') => (true, &s[1..]),
        _ => (false, s.as_str()),
    };
    let (int, frac) = match body.split_once('.') {
        Some((i, f)) => (i, f),
        None => (body, ""),
    };
    if (int.is_empty() && frac.is_empty())
        || !int.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(ValueError::IllTyped);
    }
    let frac = frac.trim_end_matches('0');
    let mut num: i128 = 0;
    for b in int.bytes().chain(frac.bytes()) {
        num = num
            .checked_mul(10)
            .and_then(|n| n.checked_add(i128::from(b - b'0')))
            .ok_or(ValueError::Unsupported)?;
    }
    let den = 10i128
        .checked_pow(u32::try_from(frac.len()).map_err(|_| ValueError::Unsupported)?)
        .ok_or(ValueError::Unsupported)?;
    Rational::new(if neg { -num } else { num }, den).ok_or(ValueError::Unsupported)
}

fn float_lexical_ok(s: &str) -> bool {
    if matches!(s, "INF" | "+INF" | "-INF" | "NaN") {
        return true;
    }
    let (mantissa, exp) = match s.find(['e', 'E']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let m = mantissa.strip_prefix(['+', '-']).unwrap_or(mantissa);
    let (int, frac) = m.split_once('.').unwrap_or((m, ""));
    if (int.is_empty() && frac.is_empty())
        || !int.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    match exp {
        None => true,
        Some(e) => {
            let e = e.strip_prefix(['+', '-']).unwrap_or(e);
            !e.is_empty() && e.bytes().all(|b| b.is_ascii_digit())
        }
    }
}

fn double_value(lex: &str) -> Result<f64, ValueError> {
    ieee_value::<f64>(lex, f64::INFINITY, f64::NAN)
}

/// Rounds the literal once, to the target precision (going through `f64` first can round a
/// `float` twice).
fn float_value(lex: &str) -> Result<f32, ValueError> {
    ieee_value::<f32>(lex, f32::INFINITY, f32::NAN)
}

fn ieee_value<F>(lex: &str, inf: F, nan: F) -> Result<F, ValueError>
where
    F: std::str::FromStr + std::ops::Neg<Output = F>,
{
    let s = collapse(lex);
    if !float_lexical_ok(&s) {
        return Err(ValueError::IllTyped);
    }
    Ok(match s.as_str() {
        "INF" | "+INF" => inf,
        "-INF" => -inf,
        "NaN" => nan,
        _ => s.parse::<F>().map_err(|_| ValueError::IllTyped)?,
    })
}

/// XML 1.0 (Fifth Edition) `NameStartChar`.
fn is_name_start(c: char) -> bool {
    matches!(c,
        ':' | 'A'..='Z' | '_' | 'a'..='z'
        | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
        | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}'
        | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
        | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}')
}

/// XML 1.0 (Fifth Edition) `NameChar`.
fn is_name_char(c: char) -> bool {
    is_name_start(c)
        || matches!(c,
            '-' | '.' | '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
}

/// XML 1.0 (Fifth Edition) `Char`.
fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..)
}

fn is_language_tag(s: &str) -> bool {
    // [a-zA-Z]{1,8}(-[a-zA-Z0-9]{1,8})*
    let mut parts = s.split('-');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty() || first.len() > 8 || !first.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    parts.all(|p| !p.is_empty() && p.len() <= 8 && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// A language tag, lower-cased. A tag outside `[a-zA-Z]{1,8}(-[a-zA-Z0-9]{1,8})*` is
/// ill-typed; one inside it that is not a well-formed BCP 47 tag (RFC 5646 §2.1
/// `Language-Tag`, e.g. `en-a`), or with `plain` not a `langtag` (the tags of
/// `rdf:PlainLiteral`, e.g. `i-klingon`), is reported as unsupported, so a check that depends
/// on it answers Unknown.
fn lang_tag(tag: &str, plain: bool) -> Result<String, ValueError> {
    if !is_language_tag(tag) {
        return Err(ValueError::IllTyped);
    }
    let tag = tag.to_ascii_lowercase();
    match super::data_ranges::is_lang_tag(&tag, plain) {
        Some(true) => Ok(tag),
        _ => Err(ValueError::Unsupported),
    }
}

fn hex_value(lex: &str) -> Result<Vec<u8>, ValueError> {
    sparq_core::hex::decode(&collapse(lex)).ok_or(ValueError::IllTyped)
}

fn base64_value(lex: &str) -> Result<Vec<u8>, ValueError> {
    // The whiteSpace facet is `collapse`: only XML whitespace may appear.
    let s: String = lex
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\n' | '\r'))
        .collect();
    if !s.len().is_multiple_of(4) {
        return Err(ValueError::IllTyped);
    }
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => u32::from(c - b'A'),
            b'a'..=b'z' => u32::from(c - b'a') + 26,
            b'0'..=b'9' => u32::from(c - b'0') + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        })
    };
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for (ci, chunk) in bytes.chunks(4).enumerate() {
        let last = ci == bytes.len() / 4 - 1;
        let pad = chunk.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return Err(ValueError::IllTyped);
        }
        let mut n: u32 = 0;
        let mut lastv = 0;
        for &c in &chunk[..4 - pad] {
            lastv = val(c).ok_or(ValueError::IllTyped)?;
            n = (n << 6) | lastv;
        }
        // XSD 1.1 `B64final`: the bits a padded final quad does not use must be zero
        // (`B04` after `==`, `B16` after `=`).
        if (pad == 2 && lastv & 0b1111 != 0) || (pad == 1 && lastv & 0b11 != 0) {
            return Err(ValueError::IllTyped);
        }
        n <<= 6 * pad as u32;
        let b = n.to_be_bytes();
        out.extend_from_slice(&b[1..4 - pad]);
    }
    Ok(out)
}

fn two_digits(s: &str) -> Option<i64> {
    if s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit()) {
        s.parse().ok()
    } else {
        None
    }
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn valid_year_digits(year: &str) -> bool {
    year.len() >= 4
        && year.bytes().all(|b| b.is_ascii_digit())
        && (year.len() == 4 || !year.starts_with('0'))
}

fn valid_day(year: i64, month: i64, day: i64) -> bool {
    let limit = match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return false,
    };
    (1..=limit).contains(&day)
}

fn split_timezone(lex: &str) -> Option<(&str, Option<i16>)> {
    if let Some(local) = lex.strip_suffix('Z') {
        return Some((local, Some(0)));
    }
    // A numeric timezone has exactly six characters, including its sign.
    if let Some(i) = lex.len().checked_sub(6) {
        if matches!(lex.as_bytes()[i], b'+' | b'-') && lex.as_bytes()[i + 3] == b':' {
            let h = two_digits(lex.get(i + 1..i + 3)?)?;
            let m = two_digits(lex.get(i + 4..)?)?;
            if h > 14 || m > 59 || (h == 14 && m != 0) {
                return None;
            }
            let offset = (h * 60 + m) as i16;
            return Some((
                &lex[..i],
                Some(if lex.as_bytes()[i] == b'-' {
                    -offset
                } else {
                    offset
                }),
            ));
        }
    }
    Some((lex, None))
}

fn clock_parts(clock: &str) -> Option<(i64, i64, i64, &str)> {
    let (hour, rest) = clock.split_once(':')?;
    let (minute, second) = rest.split_once(':')?;
    let (hour, minute) = (two_digits(hour)?, two_digits(minute)?);
    let (whole, fraction) = match second.split_once('.') {
        Some((whole, frac)) if !frac.is_empty() && frac.bytes().all(|b| b.is_ascii_digit()) => {
            (whole, frac)
        }
        Some(_) => return None,
        None => (second, ""),
    };
    let second = two_digits(whole)?;
    (minute < 60
        && second < 60
        && (hour < 24
            || (hour == 24 && minute == 0 && second == 0 && fraction.bytes().all(|b| b == b'0'))))
    .then_some((hour, minute, second, fraction))
}

fn datetime_value(lex: &str, need_tz: bool) -> Result<DateTimeValue, ValueError> {
    let s = collapse(lex);
    let (date, time) = s.split_once('T').ok_or(ValueError::IllTyped)?;
    // date: -?YYYY+-MM-DD
    let (neg, date) = match date.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, date),
    };
    let mut dp = date.splitn(3, '-');
    let (ys, ms, ds) = (dp.next(), dp.next(), dp.next());
    let (Some(ys), Some(ms), Some(ds)) = (ys, ms, ds) else {
        return Err(ValueError::IllTyped);
    };
    if !valid_year_digits(ys) {
        return Err(ValueError::IllTyped);
    }
    // A year beyond i64 is not represented, but the rest of the form is still validated
    // first (with a stand-in year of the same leap-ness: 10000 is a multiple of 400), so an
    // ill-typed literal is never reported as merely unsupported.
    let (mut year, too_big) = match ys.parse::<i64>() {
        Ok(y) => (y, false),
        Err(_) => (
            10_000 + ys[ys.len() - 4..].parse::<i64>().unwrap_or(0),
            true,
        ),
    };
    if neg {
        year = -year;
    }
    let month = two_digits(ms).ok_or(ValueError::IllTyped)?;
    let day = two_digits(ds).ok_or(ValueError::IllTyped)?;
    if !valid_day(year, month, day) {
        return Err(ValueError::IllTyped);
    }
    // time: hh:mm:ss(.s+)?(Z|(+|-)hh:mm)?
    let (clock, tz) = split_timezone(time).ok_or(ValueError::IllTyped)?;
    if need_tz && tz.is_none() {
        return Err(ValueError::IllTyped);
    }
    let (hour, minute, sec, sec_frac) = clock_parts(clock).ok_or(ValueError::IllTyped)?;
    if too_big {
        return Err(ValueError::Unsupported);
    }
    // Validated above, so the civil-date precondition holds; i128 keeps every i64 year exact.
    let days = sparq_core::civil::days_from_civil(year, month as u32, day as u32);
    let whole = days * 86_400 + i128::from(hour * 3600 + minute * 60 + sec)
        - i128::from(tz.unwrap_or(0)) * 60;
    let frac = decimal_value(&format!(
        "0.{}",
        if sec_frac.is_empty() { "0" } else { sec_frac }
    ))
    .map_err(|_| ValueError::Unsupported)?;
    let seconds = Rational::new(
        whole
            .checked_mul(frac.den)
            .and_then(|w| w.checked_add(frac.num))
            .ok_or(ValueError::Unsupported)?,
        frac.den,
    )
    .ok_or(ValueError::Unsupported)?;
    Ok(DateTimeValue {
        seconds: RationalKey(seconds),
        tz,
    })
}

fn integer_bounds(b: Builtin) -> (Option<i128>, Option<i128>) {
    use Builtin::*;
    match b {
        NonNegativeInteger => (Some(0), None),
        NonPositiveInteger => (None, Some(0)),
        PositiveInteger => (Some(1), None),
        NegativeInteger => (None, Some(-1)),
        Long => (Some(i128::from(i64::MIN)), Some(i128::from(i64::MAX))),
        Int => (Some(i128::from(i32::MIN)), Some(i128::from(i32::MAX))),
        Short => (Some(i128::from(i16::MIN)), Some(i128::from(i16::MAX))),
        Byte => (Some(i128::from(i8::MIN)), Some(i128::from(i8::MAX))),
        UnsignedLong => (Some(0), Some(i128::from(u64::MAX))),
        UnsignedInt => (Some(0), Some(i128::from(u32::MAX))),
        UnsignedShort => (Some(0), Some(i128::from(u16::MAX))),
        UnsignedByte => (Some(0), Some(i128::from(u8::MAX))),
        _ => (None, None),
    }
}

fn is_integer_type(b: Builtin) -> bool {
    use Builtin::*;
    matches!(
        b,
        Integer
            | NonNegativeInteger
            | NonPositiveInteger
            | PositiveInteger
            | NegativeInteger
            | Long
            | Int
            | Short
            | Byte
            | UnsignedLong
            | UnsignedInt
            | UnsignedShort
            | UnsignedByte
    )
}

/// The integer bounds `(min, max)` of an integer datatype's value space, `None` for
/// non-integer datatypes. Unbounded sides are `None` inside the pair.
#[must_use]
pub fn integer_range(b: Builtin) -> Option<(Option<i128>, Option<i128>)> {
    is_integer_type(b).then(|| integer_bounds(b))
}

/// The data value of a literal with lexical form `lex`, datatype IRI `datatype` and language
/// tag `lang`.
///
/// # Errors
/// [`ValueError::IllTyped`] for a lexical form outside the datatype's lexical space,
/// [`ValueError::UnknownDatatype`] for a datatype outside the OWL 2 datatype map, and
/// [`ValueError::Unsupported`] for a value this implementation cannot represent exactly.
pub fn parse_value(lex: &str, datatype: &str, lang: Option<&str>) -> Result<Value, ValueError> {
    DatatypeMap::Owl2.parse_value(lex, datatype, lang)
}

fn parse_builtin(lex: &str, b: Builtin, lang: Option<&str>) -> Result<Value, ValueError> {
    use Builtin::*;
    if lang.is_some() && b != LangString {
        return Err(ValueError::IllTyped);
    }
    // Every lexical space of the datatype map is a set of XML 1.0 `Char` strings.
    if !lex.chars().all(is_xml_char) {
        return Err(ValueError::IllTyped);
    }
    // RDF does not apply the `whiteSpace` facet: the lexical form itself must be in the
    // lexical space, so whitespace that `replace` or `collapse` would remove is ill-typed.
    let ws = |c: char| matches!(c, '\t' | '\n' | '\r');
    let well_spaced = match b {
        String | PlainLiteral | LangString | XmlLiteral | RdfsLiteral | OwlReal | AnyUri => true,
        NormalizedString => !lex.contains(ws),
        // base64Binary allows single spaces between characters (XSD 1.1 §3.3.16).
        Base64Binary => {
            !lex.contains(ws) && !lex.starts_with(' ') && !lex.ends_with(' ') && !lex.contains("  ")
        }
        _ => collapse(lex) == lex,
    };
    if !well_spaced {
        return Err(ValueError::IllTyped);
    }
    Ok(match b {
        // rdfs:Literal and owl:real have no lexical space of their own (OWL 2 §4.1).
        RdfsLiteral | OwlReal => return Err(ValueError::IllTyped),
        OwlRational => {
            // OWL 2 §4.1: `numerator '/' denominator` with no whitespace anywhere, the
            // numerator an integer and the denominator an unsigned positive integer. The form
            // is validated in full before any value is computed, so an ill-typed literal is
            // never reported as merely unsupported.
            let (n, d) = lex.split_once('/').ok_or(ValueError::IllTyped)?;
            let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
            if !digits(n.strip_prefix(['+', '-']).unwrap_or(n))
                || !digits(d)
                || d.bytes().all(|b| b == b'0')
            {
                return Err(ValueError::IllTyped);
            }
            let n = integer_value(n)?;
            let d = integer_value(d)?;
            Value::Real(RationalKey(
                Rational::new(n, d).ok_or(ValueError::Unsupported)?,
            ))
        }
        Decimal => Value::Real(RationalKey(decimal_value(lex)?)),
        _ if is_integer_type(b) => {
            let n = integer_value(lex)?;
            let (lo, hi) = integer_bounds(b);
            if lo.is_some_and(|lo| n < lo) || hi.is_some_and(|hi| n > hi) {
                return Err(ValueError::IllTyped);
            }
            Value::Real(RationalKey(
                Rational::int(n).ok_or(ValueError::Unsupported)?,
            ))
        }
        Double => {
            let d = double_value(lex)?;
            Value::Double(if d.is_nan() {
                f64::NAN.to_bits()
            } else {
                d.to_bits()
            })
        }
        Float => {
            let d = float_value(lex)?;
            Value::Float(if d.is_nan() {
                f32::NAN.to_bits()
            } else {
                d.to_bits()
            })
        }
        PlainLiteral => {
            let (text, tag) = lex.rsplit_once('@').ok_or(ValueError::IllTyped)?;
            if tag.is_empty() {
                Value::String(text.to_string())
            } else {
                Value::LangString(text.to_string(), lang_tag(tag, true)?)
            }
        }
        LangString => match lang {
            Some(l) => Value::LangString(lex.to_string(), lang_tag(l, false)?),
            None => return Err(ValueError::IllTyped),
        },
        String => Value::String(lex.to_string()),
        NormalizedString => Value::String(replace_ws(lex)),
        Token => Value::String(collapse(lex)),
        Language => {
            let s = collapse(lex);
            if !is_language_tag(&s) {
                return Err(ValueError::IllTyped);
            }
            Value::String(s)
        }
        Name | NcName | NmToken => {
            let s = collapse(lex);
            let ok = match b {
                NmToken => !s.is_empty() && s.chars().all(is_name_char),
                _ => {
                    let mut cs = s.chars();
                    cs.next().is_some_and(is_name_start)
                        && cs.all(is_name_char)
                        && (b != NcName || !s.contains(':'))
                }
            };
            if !ok {
                return Err(ValueError::IllTyped);
            }
            Value::String(s)
        }
        Boolean => match collapse(lex).as_str() {
            "true" | "1" => Value::Boolean(true),
            "false" | "0" => Value::Boolean(false),
            _ => return Err(ValueError::IllTyped),
        },
        HexBinary => Value::HexBinary(hex_value(lex)?),
        Base64Binary => Value::Base64Binary(base64_value(lex)?),
        // The lexical mapping is the identity: whitespace is part of the value.
        AnyUri => Value::AnyUri(lex.to_string()),
        DateTime => Value::DateTime(datetime_value(lex, false)?),
        DateTimeStamp => Value::DateTime(datetime_value(lex, true)?),
        Date | Time | GYear | GYearMonth | Duration => {
            Value::Temporal(temporal::parse(lex, b).ok_or(ValueError::IllTyped)?)
        }
        XmlLiteral => Value::XmlLiteral(lex.to_string()),
        _ => unreachable!("every builtin is handled above"),
    })
}

/// `true` when `v` is in the value space of `b`.
#[must_use]
pub fn in_value_space(v: &Value, b: Builtin) -> bool {
    use Builtin::*;
    if !b.families().contains(&v.family()) {
        return false;
    }
    match (b, v) {
        (OwlReal | OwlRational, Value::Real(_)) => true,
        (Decimal, Value::Real(r)) => r.0.is_decimal(),
        (_, Value::Real(r)) if is_integer_type(b) => {
            let (lo, hi) = integer_bounds(b);
            r.0.is_integer()
                && lo.is_none_or(|lo| r.0.num >= lo)
                && hi.is_none_or(|hi| r.0.num <= hi)
        }
        (NormalizedString, Value::String(s)) => !s.contains(['\t', '\n', '\r']),
        (Token, Value::String(s)) => collapse(s) == *s,
        (Language, Value::String(s)) => is_language_tag(s),
        (PlainLiteral, Value::LangString(_, t)) => {
            super::data_ranges::is_lang_tag(&t.to_ascii_lowercase(), true) == Some(true)
        }
        (NmToken, Value::String(s)) => !s.is_empty() && s.chars().all(is_name_char),
        (Name | NcName, Value::String(s)) => {
            let mut cs = s.chars();
            cs.next().is_some_and(is_name_start)
                && cs.all(is_name_char)
                && (b != NcName || !s.contains(':'))
        }
        (DateTimeStamp, Value::DateTime(d)) => d.tz.is_some(),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn val(lex: &str, local: &str) -> Result<Value, ValueError> {
        parse_value(lex, &format!("{XSD}{local}"), None)
    }

    #[test]
    fn language_tags_are_well_formed_bcp47() {
        let lang = |tag| parse_value("hi", &format!("{RDF}langString"), Some(tag));
        let plain = |lex| parse_value(lex, &format!("{RDF}PlainLiteral"), None);
        let tagged = |t: &str| Ok(Value::LangString("hi".into(), t.into()));
        // rdf:langString takes every well-formed tag: grandfathered, private use, and
        // repeated extension singletons (a validity rule, not a well-formedness one).
        assert_eq!(lang("i-Klingon"), tagged("i-klingon"));
        assert_eq!(lang("x-whatever"), tagged("x-whatever"));
        assert_eq!(lang("en-a-bb-a-cc"), tagged("en-a-bb-a-cc"));
        assert_eq!(lang("de-CH-1996"), tagged("de-ch-1996"));
        // Not well-formed (a singleton with no subtag, a five-letter region slot misread):
        // outside the value space, so unsupported rather than guessed.
        assert_eq!(lang("en-a"), Err(ValueError::Unsupported));
        assert_eq!(lang("en-x"), Err(ValueError::Unsupported));
        assert_eq!(lang("en-gb-oed-x"), Err(ValueError::Unsupported));
        assert_eq!(lang("en GB"), Err(ValueError::IllTyped));
        // rdf:PlainLiteral takes `langtag`s only.
        assert_eq!(plain("hi@en-GB"), tagged("en-gb"));
        assert_eq!(plain("hi@i-klingon"), Err(ValueError::Unsupported));
        assert_eq!(plain("hi@x-whatever"), Err(ValueError::Unsupported));
        assert!(in_value_space(
            &tagged("en-gb").unwrap(),
            Builtin::PlainLiteral
        ));
        assert!(!in_value_space(
            &tagged("i-klingon").unwrap(),
            Builtin::PlainLiteral
        ));
        assert!(in_value_space(
            &tagged("i-klingon").unwrap(),
            Builtin::LangString
        ));
        // Tags compare case-insensitively, as in `data_ranges::contains`.
        assert!(in_value_space(
            &tagged("EN-GB").unwrap(),
            Builtin::PlainLiteral
        ));
    }

    #[test]
    fn numbers_compare_by_value_across_types() {
        assert_eq!(val("1.0", "decimal"), val("1", "integer"));
        assert_eq!(val("01", "integer"), val("1", "nonNegativeInteger"));
        assert_ne!(val("1", "integer"), val("1", "double"));
        assert_eq!(
            val("sixteen", "nonNegativeInteger"),
            Err(ValueError::IllTyped)
        );
        assert_eq!(val("-1", "nonNegativeInteger"), Err(ValueError::IllTyped));
        assert_eq!(val("300", "byte"), Err(ValueError::IllTyped));
        // RDF applies no whiteSpace facet: the lexical form itself must be in the space.
        assert_eq!(val(" 42 ", "int"), Err(ValueError::IllTyped));
        assert!(val("42", "int").is_ok());
        assert_eq!(val("1/3", "decimal"), Err(ValueError::IllTyped));
        assert!(parse_value("1/3", &format!("{OWL}rational"), None).is_ok());
        assert_eq!(
            parse_value("1", &format!("{OWL}real"), None),
            Err(ValueError::IllTyped)
        );
    }

    #[test]
    fn rationals_order_and_classify() {
        let third = Rational::new(1, 3).unwrap();
        let half = Rational::new(2, 4).unwrap();
        assert!(third < half);
        assert!(half.is_decimal());
        assert!(!third.is_decimal());
        assert_eq!(Rational::new(-7, 2).unwrap().floor(), -4);
        assert_eq!(Rational::new(-7, 2).unwrap().ceil(), -3);
        assert_eq!(Rational::new(6, -3), Rational::int(-2));
        // i128::MIN is outside the represented range; everything near it stays exact.
        assert_eq!(Rational::new(i128::MIN, 1), None);
        assert_eq!(Rational::new(1, i128::MIN), None);
        assert_eq!(Rational::int(i128::MIN), None);
        let lo = Rational::new(i128::MIN + 1, 2).unwrap();
        assert_eq!(lo.ceil(), (i128::MIN + 2) / 2);
        assert_eq!(lo.floor(), i128::MIN / 2);
        // A non-integral negative third near the bound: truncation rounds toward zero, so
        // the floor is one below it, and the order is exact against the neighbours.
        let third = Rational::new(i128::MIN + 1, 3).unwrap();
        let q = (i128::MIN + 1) / 3;
        assert_eq!((third.floor(), third.ceil()), (q - 1, q));
        assert!(Rational::int(q - 1).unwrap() < third && third < Rational::int(q).unwrap());
        assert!(lo < third && third < Rational::new(i128::MIN + 1, 4).unwrap());
        assert!(third < Rational::new(i128::MIN + 2, 3).unwrap());
        assert_eq!(Rational::new(i128::MAX, -3), Some(third));
        let dec = |s: &str| val(s, "decimal").unwrap();
        assert!(
            dec("-17014118346046923173168730371588410572.7")
                < dec("-17014118346046923173168730371588410572.5")
        );
    }

    #[test]
    fn strings_booleans_binaries() {
        assert_eq!(val("  a  b ", "token"), Err(ValueError::IllTyped));
        assert_eq!(val("a b", "token"), Ok(Value::String("a b".into())));
        assert_eq!(val("a\nb", "normalizedString"), Err(ValueError::IllTyped));
        assert_eq!(
            val("aGk =", "base64Binary"),
            Ok(Value::Base64Binary(b"hi".to_vec()))
        );
        assert_eq!(val("aGk=\n", "base64Binary"), Err(ValueError::IllTyped));
        // anyURI maps lexical forms to values unchanged, whitespace included.
        assert_eq!(val(" a ", "anyURI"), Ok(Value::AnyUri(" a ".into())));
        assert_ne!(val(" a ", "anyURI"), val("a", "anyURI"));
        assert_ne!(val("a  b", "anyURI"), val("a b", "anyURI"));
        assert_eq!(val("1", "boolean"), val("true", "boolean"));
        assert_eq!(val("yes", "boolean"), Err(ValueError::IllTyped));
        assert_eq!(
            val("0FB7", "hexBinary"),
            Ok(Value::HexBinary(vec![0x0f, 0xb7]))
        );
        assert_eq!(val("0FB", "hexBinary"), Err(ValueError::IllTyped));
        assert_eq!(
            val("aGk=", "base64Binary"),
            Ok(Value::Base64Binary(b"hi".to_vec()))
        );
        assert_eq!(val("en-GB", "language"), Ok(Value::String("en-GB".into())));
        assert_eq!(val("1abc", "NCName"), Err(ValueError::IllTyped));
        assert_eq!(
            parse_value("hi", &format!("{RDF}langString"), Some("EN")),
            Ok(Value::LangString("hi".into(), "en".into()))
        );
        assert_eq!(
            parse_value("hi", &format!("{XSD}string"), Some("en")),
            Err(ValueError::IllTyped)
        );
        assert_eq!(
            parse_value("x", "http://www.w3.org/2001/XMLSchema#date", None),
            Err(ValueError::UnknownDatatype)
        );
    }

    #[test]
    fn datetimes_normalise_timezones() {
        let a = val("2024-01-01T12:00:00Z", "dateTime").unwrap();
        let b = val("2024-01-01T13:00:00+01:00", "dateTime").unwrap();
        let (Value::DateTime(a), Value::DateTime(b)) = (a, b) else {
            panic!()
        };
        assert_eq!(a.seconds, b.seconds);
        assert!(val("2024-02-30T00:00:00", "dateTime").is_err());
        assert!(val("2024-02-29T00:00:00", "dateTime").is_ok());
        assert!(val("2024-01-01T00:00:00", "dateTimeStamp").is_err());
        assert!(val("2024-01-01T24:00:00", "dateTime").is_ok());
    }

    #[test]
    fn value_space_membership() {
        let one = val("1", "integer").unwrap();
        let half = val("0.5", "decimal").unwrap();
        assert!(in_value_space(&one, Builtin::PositiveInteger));
        assert!(!in_value_space(&half, Builtin::Integer));
        assert!(in_value_space(&half, Builtin::OwlReal));
        assert!(!in_value_space(&one, Builtin::Double));
        assert!(!in_value_space(
            &Value::String("a".into()),
            Builtin::LangString
        ));
        assert!(in_value_space(
            &Value::String("a".into()),
            Builtin::PlainLiteral
        ));
        assert!(in_value_space(&Value::String("a b".into()), Builtin::Token));
        assert!(!in_value_space(&Value::String(" a".into()), Builtin::Token));
        assert!(in_value_space(&one, Builtin::RdfsLiteral));
        assert_eq!(
            builtin(&builtin_iri(Builtin::NmToken)),
            Some(Builtin::NmToken)
        );
    }
}
