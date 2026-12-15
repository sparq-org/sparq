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
pub const TAG: u64 = u64::from_be_bytes(*b"EXACTTB1");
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
pub const LANG_BASE: u64 = 12;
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
    if fraction.len() > 18 {
        return None;
    }
    let mut v = format!("{a}{fraction:0<18}").parse::<i128>().ok()?;
    if s.starts_with('-') {
        v = -v;
    }
    (v.unsigned_abs() < (1 << 96)).then_some(v)
}

fn string_key(s: &str) -> i128 {
    (0..12).fold(0, |v, i| {
        v * 257 + s.as_bytes().get(i).map_or(0, |&b| i128::from(b) + 1)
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
        Term::NamedNode(_) => IRI,
        Term::BlankNode(_) => BLANK,
        Term::Triple(_) => return Err(INVALID),
        Term::Literal(l) => {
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
                    STRING
                }
                Some("string") => {
                    value = 1;
                    LONG
                }
                _ if l.language().is_some() => {
                    if s.len() > 12 {
                        LANG_LONG
                    } else {
                        let tag = l.language().expect("language").to_ascii_lowercase();
                        let h = Sha256::new_with_prefix(b"EXACTLG1")
                            .chain_update(tag)
                            .finalize();
                        let family = Fr::from_be_bytes_mod_order(&h[..30]) + Fr::from(LANG_BASE);
                        return Ok([id, family, Fr::from(string_key(s))]);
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
