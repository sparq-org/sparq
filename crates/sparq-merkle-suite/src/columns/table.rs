//! Fixed issuer projections. The first page contains the entire set. Each
//! remaining page contains every triple of one predicate, in the same order.
use super::{date_code, Error, Fr, Term, INVALID};
use ark_ff::PrimeField;
use oxrdf::{Literal, NamedNode, Quad};
use sha2::{Digest, Sha256};
use sparq_zk::poseidon2::hash;

pub const PAGES: [(&str, usize); 5] = [
    ("", super::CAPACITY),
    ("urn:payments:account", 8),
    ("urn:payments:amount", 8),
    ("urn:payments:returned", 8),
    ("urn:payments:category", 16),
];
/// Public lexical limits for the signed schema. Absence means the
/// predicate provides no short-text guarantee.
pub const TEXT_BYTES: usize = 12;
pub const NAME: &str = "https://schema.org/name";
pub fn text_limit(predicate: &str) -> Option<usize> {
    (predicate == NAME || PAGES[1..].iter().any(|(name, _)| *name == predicate))
        .then_some(TEXT_BYTES)
}

/// Ground payment facts can participate in canonical cuts even when
/// several projected rows share the same ordered value.
pub fn ground(predicate: &str) -> bool {
    PAGES[2..].iter().any(|(name, _)| *name == predicate)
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
        || !matches!(s.len(), 19 | 20 | 25)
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
    let (tag, h, m) = match &s[19..] {
        "" => (0, 0, 0),
        "Z" => (1, 0, 0),
        z if z.len() == 6 && matches!(z.as_bytes()[0], b'+' | b'-') && z.as_bytes()[3] == b':' => (
            if z.starts_with('+') { 2 } else { 3 },
            field(20, 2)?,
            field(23, 2)?,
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
        | m << 46;
    Some((
        if tag == 0 { LOCAL_TIME } else { DATETIME },
        u64::from_be_bytes(k[1..9].try_into().ok()?) as i128,
        Fr::from(TIME_BASE) + Fr::from(code),
    ))
}
pub const SCALE: i128 = 1_000_000_000_000_000_000;
pub const OFFSET: u128 = 1 << 110;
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
    (v.unsigned_abs() < (1 << 109)).then_some(v)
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
                        } else if s.contains('.') {
                            (DEC, 3)
                        } else {
                            (DEC_ZERO, 5)
                        };
                        if &number(v, kind) == t {
                            id = Fr::from(OFFSET * base) + Fr::from(v);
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
                    if tag.len() > 12 && s.is_empty() {
                        OTHER
                    } else if s.len() > 12 || tag.len() > 12 {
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
    pub pages: [Vec<[Fr; 6]>; PAGES.len()],
    pub dictionary: Vec<Term>,
}
impl Table {
    pub(super) fn new(rows: &[Quad]) -> Result<Self, Error> {
        let mut table = Self::default();
        for q in rows {
            let terms = [
                Term::from(q.subject.clone()),
                Term::from(q.predicate.clone()),
                q.object.clone(),
            ];
            let [s, k, _] = encode(&terms[0])?;
            let [p, _, _] = encode(&terms[1])?;
            let [o, t, v] = encode(&terms[2])?;
            // Do not sign an opaque fallback for an out-of-profile XSD value.
            if t == Fr::from(OTHER)
                && matches!(&q.object, Term::Literal(l) if l.datatype().as_str().starts_with(XSD))
            {
                return Err(INVALID);
            }
            // Computed results have a wider reversible interval. The
            // smaller input bound leaves headroom for a full sum.
            if [INT, DEC, DEC_ZERO].iter().any(|&kind| t == Fr::from(kind)) {
                let bound = Fr::from(1u128 << 96);
                if v >= bound && -v >= bound {
                    return Err(INVALID);
                }
            }
            let predicate = q.predicate.as_str();
            if ground(predicate) && (k == Fr::from(BLANK) || t == Fr::from(BLANK)) {
                return Err(INVALID);
            }
            if text_limit(predicate).is_some() {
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
            for (i, (name, cap)) in PAGES.iter().enumerate() {
                if i == 0 || *name == q.predicate.as_str() {
                    let page = &mut table.pages[i];
                    if page.len() == *cap {
                        return Err(INVALID);
                    }
                    page.push([s, k, p, o, t, v]);
                }
            }
        }
        for (i, (_, cap)) in PAGES.into_iter().enumerate() {
            let page = &mut table.pages[i];
            let mut words = vec![TAG.into(), Fr::from(i as u64), Fr::from(page.len() as u64)];
            page.resize(cap, Default::default());
            words.extend(page.iter().flatten());
            table.roots[i] = hash(&words);
        }
        Ok(table)
    }
}
