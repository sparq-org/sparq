//! Fixed issuer projections. The first page contains the entire set. Each
//! remaining page contains every triple of one predicate, in the same order.
use super::{date_code, Error, Fr, Term, INVALID};
use ark_ff::PrimeField;
use oxrdf::{Literal, NamedNode, Quad};
use sha2::{Digest, Sha256};
use sparq_zk::poseidon2::hash;

pub const PAGES: [(&str, usize); 11] = [
    ("", super::CAPACITY),
    ("urn:payments:account", 8),
    ("urn:payments:amount", 8),
    ("urn:payments:returned", 8),
    ("urn:payments:category", 16),
    (NAME, 16),
    ("urn:payments:p", 8),
    ("urn:payments:q", 8),
    ("urn:payments:next", 8),
    ("http://www.w3.org/1999/02/22-rdf-syntax-ns#first", 8),
    ("http://www.w3.org/1999/02/22-rdf-syntax-ns#rest", 8),
];
/// Public lexical limits for the signed schema. Absence means the
/// predicate provides no short-text guarantee.
pub const TEXT_BYTES: usize = 12;
pub const NAME: &str = "https://schema.org/name";
pub fn text_limit(predicate: &str) -> Option<usize> {
    (predicate == NAME || PAGES[1..5].iter().any(|(name, _)| *name == predicate))
        .then_some(TEXT_BYTES)
}

/// Ground payment facts can participate in canonical cuts even when
/// several projected rows share the same ordered value.
pub fn ground(predicate: &str) -> bool {
    PAGES[2..5].iter().any(|(name, _)| *name == predicate)
}

/// Page sizes are signed schema properties. They never depend on occupancy.
pub fn page_capacity(page: usize, schema: u64) -> usize {
    if schema == super::INDEXED_SCHEMA && page >= PAGES.len() {
        return super::directory::GROUP;
    }
    if page == 0 {
        super::capacity(schema).unwrap_or_default()
    } else if schema == super::NUMERIC_SCHEMA && matches!(page, 1 | 2 | 6 | 7) {
        2
    } else {
        PAGES[page].1
    }
}
/// An IRI key is a sequence of big-endian 240-bit words. NUL is
/// forbidden in a validated IRI, so trailing zero padding sorts first.
pub const IRI_WORDS: usize = super::WIDE_IRI_BYTES.div_ceil(30);
pub fn ordered_subject(page: usize, schema: u64) -> bool {
    schema == super::NUMERIC_SCHEMA && matches!(page, 1 | 2 | 6 | 7)
}
/// Signed subject sort words for a validated IRI, or `None` beyond the
/// issuer's byte limit. Compare the fields in order, including padding.
pub fn subject_key(iri: &NamedNode) -> Option<[Fr; IRI_WORDS]> {
    let iri = iri.as_str().as_bytes();
    if iri.len() > super::WIDE_IRI_BYTES {
        return None;
    }
    let mut bytes = [0u8; IRI_WORDS * 30];
    bytes[..iri.len()].copy_from_slice(iri);
    Some(std::array::from_fn(|i| {
        Fr::from_be_bytes_mod_order(&bytes[30 * i..30 * (i + 1)])
    }))
}
/// Object type guaranteed by the issuer under the numeric profile.
pub fn quantity(predicate: &str, schema: u64) -> bool {
    schema == super::NUMERIC_SCHEMA && [2, 6, 7].iter().any(|&i| predicate == PAGES[i].0)
}
/// Width of the fixed NUMERIC4 quantity order key.
pub const QUANTITY_WORDS: usize = (super::WIDE_TEXT_BYTES + 2).div_ceil(30);

/// Stable NUMERIC4 tie order, independent of graph loading and dictionary IDs.
/// Compare fields lexicographically. Nonnegative canonical integers below
/// 2^30 follow all remaining quantities and are compared by value. The first
/// class uses the original RDF spelling. Both classes are fixed by the schema.
pub fn quantity_key(l: &Literal) -> Option<[Fr; QUANTITY_WORDS]> {
    let mut bytes = [0u8; QUANTITY_WORDS * 30];
    let integer = l.datatype() == oxrdf::vocab::xsd::INTEGER;
    let text = l.value();
    if (!integer && l.datatype() != oxrdf::vocab::xsd::DECIMAL)
        || text.len() > super::WIDE_TEXT_BYTES
        || numeric(text, !integer)?.unsigned_abs() >= 1 << 123
    {
        return None;
    }
    let inline = text
        .parse::<u32>()
        .ok()
        .filter(|&v| integer && v < 1 << 30 && v.to_string() == text);
    if let Some(v) = inline {
        bytes[0] = 2;
        bytes[1..5].copy_from_slice(&v.to_be_bytes());
    } else {
        bytes[0] = 1;
        bytes[1..1 + text.len()].copy_from_slice(text.as_bytes());
        // The closing quote sorts before any numeric lexical byte.
        // For equal text the decimal datatype precedes integer.
        bytes[1 + super::WIDE_TEXT_BYTES] = u8::from(integer);
    }
    Some(std::array::from_fn(|i| {
        Fr::from_be_bytes_mod_order(&bytes[30 * i..30 * (i + 1)])
    }))
}
pub fn account_iri(predicate: &str, schema: u64) -> bool {
    schema == super::NUMERIC_SCHEMA && predicate == PAGES[1].0
}
pub const TAG: u64 = u64::from_be_bytes(*b"EXACTTB2");
pub const IRI: u64 = 1;
pub const BLANK: u64 = 2;
pub const INT: u64 = 3;
pub const DEC: u64 = 4;
pub const DATE: u64 = 5;
pub const BOOL: u64 = 6;
pub const STRING: u64 = 7;
pub const LONG: u64 = 8;
pub const OTHER: u64 = 9;
pub const DEC_ZERO: u64 = 10;
pub const LANG_LONG: u64 = 11;
/// Short language-tagged strings use a comparison family per normalized tag.
pub const LANG_BASE: u64 = 15;
pub const DATETIME: u64 = 12;
pub const LOCAL_TIME: u64 = 13;
pub const DURATION: u64 = 14;
pub const TEXT_BASE: u128 = 1 << 120;
pub const TIME_BASE: u128 = 1 << 121;
pub const DURATION_BASE: u128 = 1 << 122;
pub fn iri_base() -> Fr {
    Fr::from(1u128 << 120) * Fr::from(1u128 << 121)
}
pub fn text_id(value: Fr, tag: Fr) -> Fr {
    Fr::from(TEXT_BASE) + value + tag * Fr::from(1u128 << 125)
}
/// Canonical XSD duration of a minute offset in the timezone range.
pub fn duration(minutes: i32) -> Term {
    let h = minutes.unsigned_abs() / 60;
    let m = minutes.unsigned_abs() % 60;
    let mut s = String::from(if minutes < 0 { "-PT" } else { "PT" });
    if h > 0 {
        s += &format!("{h}H");
    }
    if m > 0 {
        s += &format!("{m}M");
    }
    if minutes == 0 {
        s += "0S";
    }
    Literal::new_typed_literal(s, oxrdf::vocab::xsd::DAY_TIME_DURATION).into()
}
fn offset(s: &str) -> Option<i32> {
    let t = s.strip_prefix('-').unwrap_or(s).strip_prefix("PT")?;
    let (h, t) = t.split_once('H').unwrap_or(("0", t));
    let h = h.parse::<i32>().ok()?;
    let m = if matches!(t, "" | "0S") {
        0
    } else {
        t.strip_suffix('M')?.parse::<i32>().ok()?
    };
    ((0..=14).contains(&h) && (0..60).contains(&m))
        .then(|| (60 * h + m) * if s.starts_with('-') { -1 } else { 1 })
}
// Reversible local components alongside the independent instant key. The
// zone tag distinguishes no zone, Z, positive and negative offsets.
fn timestamp(l: &Literal) -> Option<(u64, i128, Fr)> {
    use crate::key_class::*;
    let s = l.value();
    let k = crate::comparison_key(l);
    if !s.is_ascii()
        || !(19..=29).contains(&s.len())
        || !matches!(k[0], DATE_TIME | LOCAL_DATE_TIME)
        || s.as_bytes()[10] != b'T'
        || s.starts_with("0000")
    {
        return None;
    }
    let field = |i: usize, n: usize| {
        let text = &s[i..i + n];
        if !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse::<u64>().ok()
    };
    // Retain both the value and the written precision so, for
    // example, .1 and .100 compare equal but remain distinct RDF terms.
    let end = s[19..].find(['Z', '+', '-']).map_or(s.len(), |i| i + 19);
    let (millis, precision) = if end == 19 {
        (0, 0)
    } else {
        let digits = s[19..end].strip_prefix('.')?;
        if !(1..=3).contains(&digits.len()) {
            return None;
        }
        (
            field(20, digits.len())? * 10u64.pow(3 - digits.len() as u32),
            digits.len() as u64,
        )
    };
    let (tag, h, m) = match &s[end..] {
        "" => (0, 0, 0),
        "Z" => (1, 0, 0),
        z if z.len() == 6 && matches!(z.as_bytes()[0], b'+' | b'-') && z.as_bytes()[3] == b':' => (
            if z.starts_with('+') { 2 } else { 3 },
            field(end + 1, 2)?,
            field(end + 4, 2)?,
        ),
        _ => return None,
    };
    if h > 14 || m > 59 || (h == 14 && m != 0) || field(11, 2)? > 23 {
        return None;
    }
    let code = field(0, 4)?
        | field(5, 2)? << 14
        | field(8, 2)? << 18
        | field(11, 2)? << 23
        | field(14, 2)? << 28
        | field(17, 2)? << 34
        | tag << 40
        | h << 42
        | m << 46
        | millis << 52
        | precision << 62;
    Some((
        if tag == 0 { LOCAL_TIME } else { DATETIME },
        u64::from_be_bytes(k[1..9].try_into().ok()?) as i128,
        Fr::from(TIME_BASE) + Fr::from(code),
    ))
}
pub const SCALE: i128 = 1_000_000_000_000_000_000;
pub const OFFSET: u128 = 1 << 126;
/// Text identities end below this interval. Even the largest numeric
/// identity stays below the short IRI range.
pub fn numeric_base() -> Fr {
    Fr::from(1u128 << 118) * Fr::from(1u128 << 118)
}
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

/// Canonical lexical form of a computed fixed-point value.
pub fn number(v: i128, kind: u64) -> Term {
    let decimal = kind == DEC;
    let sign = if v < 0 { "-" } else { "" };
    let m = v.unsigned_abs();
    let mut text = format!("{sign}{}", m / SCALE as u128);
    if decimal && m.is_multiple_of(SCALE as u128) {
        text.push_str(".0");
    } else if decimal {
        text.push_str(format!(".{:018}", m % SCALE as u128).trim_end_matches('0'));
    }
    Literal::new_typed_literal(
        text,
        NamedNode::new_unchecked(format!(
            "{XSD}{}",
            if kind == INT { "integer" } else { "decimal" }
        )),
    )
    .into()
}

fn numeric(s: &str, decimal: bool) -> Option<i128> {
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (a, b) = match digits.split_once('.') {
        Some(pair) if decimal => pair,
        Some(_) => return None,
        None => (digits, ""),
    };
    if (a.is_empty() && b.is_empty()) || !a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let fraction = b.trim_end_matches('0');
    if b.len() > 18 {
        return None;
    }
    let mut v = format!("{a}{fraction:0<18}").parse::<i128>().ok()?;
    if s.starts_with('-') {
        v = -v;
    }
    (v.unsigned_abs() < (1 << 125)).then_some(v)
}

fn string_key(s: &str) -> i128 {
    (0..12).fold(0, |v, i| {
        v * 512 + s.as_bytes().get(i).map_or(0, |&b| i128::from(b) + 1)
    })
}

/// Identity, comparison family and comparison key. Zero identity is reserved.
/// Hash framed N-Triples terms into a disjoint range with room for slot
/// scoping. Canonical computed numerics use a reversible identity instead.
pub fn encode(t: &Term) -> Result<[Fr; 3], Error> {
    let text = t.to_string();
    let digest = Sha256::new_with_prefix(b"EXACTTM1")
        .chain_update((text.len() as u64).to_be_bytes())
        .chain_update(text)
        .finalize();
    let mut id = Fr::from_be_bytes_mod_order(&digest[..30]) * Fr::from(16)
        + Fr::from(1u128 << 124) * Fr::from(1u128 << 124);
    let mut value = 0i128;
    let kind = match t {
        Term::NamedNode(i) => {
            if i.as_str().len() <= 30 {
                let mut bytes = [0u8; 30];
                bytes[..i.as_str().len()].copy_from_slice(i.as_str().as_bytes());
                id = iri_base() + Fr::from_be_bytes_mod_order(&bytes);
            }
            IRI
        }
        Term::BlankNode(_) => BLANK,
        Term::Triple(_) => return Err(INVALID),
        Term::Literal(l) => {
            if l.direction().is_some() {
                return Err(INVALID);
            }
            let s = l.value();
            match l.datatype().as_str().strip_prefix(XSD) {
                Some("integer" | "decimal") => {
                    let decimal = l.datatype().as_str().ends_with("decimal");
                    if let Some(v) = numeric(s, decimal) {
                        value = v;
                        let (kind, base) = if !decimal {
                            (INT, 1)
                        } else if s.split_once('.').is_some_and(|(_, frac)| !frac.is_empty()) {
                            (DEC, 3)
                        } else {
                            (DEC_ZERO, 5)
                        };
                        if &number(v, kind) == t {
                            id = numeric_base()
                                + Fr::from(OFFSET) * Fr::from(base as u64)
                                + Fr::from(v);
                        }
                        kind
                    } else {
                        OTHER
                    }
                }
                Some("dateTime") => {
                    if let Some((kind, v, key)) = timestamp(l) {
                        value = v;
                        id = key;
                        kind
                    } else {
                        OTHER
                    }
                }
                Some("dayTimeDuration") => {
                    if let Some(v) = offset(s).filter(|v| duration(*v) == *t) {
                        value = v.into();
                        id = Fr::from(DURATION_BASE) + Fr::from(value);
                        DURATION
                    } else {
                        OTHER
                    }
                }
                Some("date") => match date_code(l) {
                    Ok(d) => {
                        value = d.into();
                        DATE
                    }
                    Err(_) => OTHER,
                },
                Some("boolean") => match s {
                    "true" | "1" => {
                        value = 1;
                        BOOL
                    }
                    "false" | "0" => BOOL,
                    _ => OTHER,
                },
                Some("string") if s.len() <= 12 => {
                    value = string_key(s);
                    id = text_id(Fr::from(value), Fr::from(0));
                    STRING
                }
                Some("string") => {
                    value = 1;
                    LONG
                }
                _ if l.language().is_some() => {
                    let tag = l.language().expect("language").to_ascii_lowercase();
                    if s.len() > 12 || tag.len() > 12 {
                        value = i128::from(!s.is_empty());
                        LANG_LONG
                    } else {
                        let family = Fr::from(string_key(&tag)) + Fr::from(LANG_BASE);
                        let value = Fr::from(string_key(s));
                        return Ok([text_id(value, family), family, value]);
                    }
                }
                _ => OTHER,
            }
        }
    };
    Ok([id, kind.into(), value.into()])
}

#[derive(Clone, Default)]
pub struct Table {
    pub roots: [Fr; PAGES.len()],
    pub text: super::text::Columns,
    pub references: super::reference::Columns,
    pub directories: [super::directory::Directory; 2],
    pub subject_keys: [Vec<[Fr; IRI_WORDS]>; PAGES.len()],
    pub quantity_keys: [Vec<[Fr; QUANTITY_WORDS]>; PAGES.len()],
    pub pages: [Vec<[Fr; 6]>; PAGES.len()],
    pub dictionary: Vec<Term>,
}
impl Table {
    /// For queries which need the signed message but open no table rows.
    /// Keep the signature preimage complete without copying private data.
    pub fn roots_only(&self) -> Self {
        let mut out = Self {
            roots: self.roots,
            ..Default::default()
        };
        for (target, source) in out.directories.iter_mut().zip(&self.directories) {
            target.root = source.root;
        }
        out.text.roots = self.text.roots;
        out.references.roots = self.references.roots;
        out
    }

    pub fn signed_roots(&self, schema: u64) -> impl Iterator<Item = Fr> + '_ {
        self.roots
            .into_iter()
            .chain(
                self.directories
                    .iter()
                    .take(if schema == super::INDEXED_SCHEMA {
                        2
                    } else {
                        0
                    })
                    .map(|d| d.root),
            )
            .chain(self.references.roots.iter().copied().take(
                if schema == super::REFERENCE_SCHEMA {
                    self.references.roots.len()
                } else {
                    0
                },
            ))
            .chain(
                self.text
                    .roots
                    .iter()
                    .copied()
                    .take(if schema == super::TEXT_SCHEMA {
                        super::text::VIEWS.len()
                    } else {
                        0
                    }),
            )
    }
    pub(super) fn new(
        rows: &[Quad],
        schema: u64,
        holder: super::ParseHolder,
        registry: bool,
    ) -> Result<Self, Error> {
        let wide = schema != super::SCHEMA;
        let mut table = Self::default();
        for q in rows {
            let terms = [
                Term::from(q.subject.clone()),
                Term::from(q.predicate.clone()),
                q.object.clone(),
            ];
            if terms.iter().any(|t| match t {
                Term::NamedNode(i) => i.as_str().len() > super::WIDE_IRI_BYTES,
                Term::Literal(l) => {
                    (l.value().len() > super::WIDE_TEXT_BYTES
                        && l.datatype().as_str() != "https://w3id.org/security#multibase")
                        || l.language()
                            .is_some_and(|tag| tag.len() > super::WIDE_TEXT_BYTES)
                }
                _ => false,
            }) {
                return Err(INVALID);
            }
            let [s, k, _] = encode(&terms[0])?;
            let [p, _, _] = encode(&terms[1])?;
            let [o, t, v] = encode(&terms[2])?;
            // The holder key is an identity-only literal. Reject all
            // other opaque types, including custom and RDF datatypes.
            if t == Fr::from(OTHER)
                && !matches!(&q.object, Term::Literal(l)
                    if l.datatype().as_str() == "https://w3id.org/security#multibase"
                    && q.predicate.as_str() == "https://w3id.org/security#publicKeyMultibase"
                    && holder(l.value()).is_ok())
            {
                return Err(INVALID);
            }
            // Computed results have a wider reversible interval. The
            // smaller input bound leaves headroom for a full sum.
            if [INT, DEC, DEC_ZERO].iter().any(|&kind| t == Fr::from(kind)) {
                let bound = Fr::from(1u128 << if wide { 123 } else { 96 });
                if v >= bound && -v >= bound {
                    return Err(INVALID);
                }
            }
            let predicate = q.predicate.as_str();
            if quantity(predicate, schema)
                && (k != Fr::from(IRI) || ![INT, DEC, DEC_ZERO].iter().any(|&v| t == Fr::from(v)))
            {
                return Err(INVALID);
            }
            if account_iri(predicate, schema) && (k != Fr::from(IRI) || t != Fr::from(IRI)) {
                return Err(INVALID);
            }
            if ground(predicate) && (k == Fr::from(BLANK) || t == Fr::from(BLANK)) {
                return Err(INVALID);
            }
            if wide && predicate == NAME && t != Fr::from(STRING) && t != Fr::from(LONG) {
                return Err(INVALID);
            }
            if matches!(schema, super::TEXT_SCHEMA | super::REFERENCE_SCHEMA) && predicate == NAME {
                let Term::Literal(l) = &q.object else {
                    return Err(INVALID);
                };
                if schema == super::REFERENCE_SCHEMA {
                    table.references.push(l.value());
                } else {
                    table.text.push(l.value());
                }
            }
            if !wide && text_limit(predicate).is_some() {
                if predicate == NAME {
                    if t != Fr::from(STRING) {
                        return Err(INVALID);
                    }
                } else if terms
                    .iter()
                    .any(|x| matches!(x, Term::NamedNode(i) if i.as_str().len() > 30))
                    || [LONG, LANG_LONG, OTHER, DURATION]
                        .iter()
                        .any(|&kind| t == Fr::from(kind))
                {
                    return Err(INVALID);
                }
            }
            table.dictionary.extend(terms);
            for (i, (name, _)) in PAGES.iter().enumerate() {
                if i == 0 || *name == q.predicate.as_str() {
                    let page = &mut table.pages[i];
                    if page.len() == page_capacity(i, schema) {
                        return Err(INVALID);
                    }
                    page.push([s, k, p, o, t, v]);
                    if ordered_subject(i, schema) {
                        let oxrdf::NamedOrBlankNode::NamedNode(iri) = &q.subject else {
                            return Err(INVALID);
                        };
                        table.subject_keys[i].push(subject_key(iri).ok_or(INVALID)?);
                    }
                    if quantity(name, schema) {
                        let Term::Literal(l) = &q.object else {
                            return Err(INVALID);
                        };
                        table.quantity_keys[i].push(quantity_key(l).ok_or(INVALID)?);
                    }
                }
            }
        }
        if schema == super::TEXT_SCHEMA {
            table.text.finish(registry);
        } else if schema == super::REFERENCE_SCHEMA {
            table.references.finish();
        }
        if schema == super::INDEXED_SCHEMA {
            let skip = PAGES[1..]
                .iter()
                .map(|(name, _)| {
                    let t = Term::NamedNode(NamedNode::new_unchecked(*name));
                    encode(&t).map(|encoded| encoded[0])
                })
                .collect::<Result<Vec<_>, _>>()?;
            table.directories = [
                super::directory::Directory::build(0, &table.pages[0], &[], registry)?,
                super::directory::Directory::build(1, &table.pages[0], &skip, registry)?,
            ];
        }
        for (i, (name, _)) in PAGES.iter().enumerate() {
            let cap = page_capacity(i, schema);
            let page = &mut table.pages[i];
            let mut words = vec![TAG.into(), Fr::from(i as u64), Fr::from(page.len() as u64)];
            page.resize(cap, Default::default());
            words.extend(page.iter().flatten());
            let mut keys = vec![];
            if ordered_subject(i, schema) {
                table.subject_keys[i].resize(cap, Default::default());
                keys.extend(table.subject_keys[i].iter().flatten());
            }
            if quantity(name, schema) {
                table.quantity_keys[i].resize(cap, Default::default());
                keys.extend(table.quantity_keys[i].iter().flatten());
            }
            if registry {
                use super::registry;
                table.roots[i] = registry::chain(&registry::page(i, page, keys.into_iter()));
                continue;
            }
            words.extend(keys);
            table.roots[i] = hash(&words);
        }
        Ok(table)
    }
}

#[test]
fn subject_words_preserve_byte_order_and_zero_padding() {
    use super::WIDE_IRI_BYTES;
    use ark_ff::BigInteger;

    for n in [30, 31, 60, 61, WIDE_IRI_BYTES] {
        let prefix = format!("urn:{}", "a".repeat(n - 5));
        let [a, b] = ["a", "b"].map(|end| {
            let iri = NamedNode::new(format!("{prefix}{end}")).unwrap();
            let words = subject_key(&iri).unwrap();
            let bytes = words
                .iter()
                .flat_map(|word| {
                    let raw = word.into_bigint().to_bytes_be();
                    assert_eq!(&raw[..2], &[0; 2]);
                    raw.into_iter().skip(2)
                })
                .collect::<Vec<_>>();
            assert_eq!(&bytes[..n], iri.as_str().as_bytes());
            assert!(bytes[n..].iter().all(|byte| *byte == 0));
            words
        });
        assert!(a < b);
    }
    let over = NamedNode::new(format!("urn:{}", "a".repeat(WIDE_IRI_BYTES - 3))).unwrap();
    assert!(subject_key(&over).is_none());
}
