//! Complete TEXTMAP1 projections of the plain schema:name page, in page
//! order. The issuer computes every view independently of any future query.
//! A cast error is an unbound result at a live position.
use super::{table, Fr, WIDE_TEXT_BYTES};
use ark_ff::PrimeField;
use oxrdf::{vocab::xsd, Literal, NamedNode, Term};
use sha2::{Digest, Sha256};
use sparq_zk::poseidon2::hash;

/// Case conversion tables signed under TEXTMAP1. A table change
/// requires a separate schema, even on the issuer's build.
pub const UNICODE_VERSION: (u8, u8, u8) = (17, 0, 0);
pub const DOMAIN: u64 = u64::from_be_bytes(*b"TXTNAME1");
pub const PAGE: usize = 5;
pub const ROWS: usize = table::PAGES[PAGE].1;
pub const CHUNK: usize = 31;
pub const WORDS: usize = WIDE_TEXT_BYTES.div_ceil(CHUNK);

/// The discriminants are signed. Never reuse an index for a different view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum View {
    Upper = 0,
    Lower = 1,
    Length = 2,
    Integer = 3,
    Boolean = 4,
    Decimal = 5,
    Double = 6,
    Float = 7,
    DateTime = 8,
    Iri = 9,
    Bytes = 10,
    Tail = 11,
}
use View::*;

pub const VIEWS: [View; 12] = [
    Upper, Lower, Length, Integer, Boolean, Decimal, Double, Float, DateTime, Iri, Bytes, Tail,
];

impl View {
    pub fn width(self) -> usize {
        match self {
            Bytes | Tail => WORDS,
            _ => 1,
        }
    }

    /// Unary views use the complete RDF result, including datatype and
    /// lexical form. The two raw byte views have no unary result.
    pub fn map(self, raw: &str) -> Option<Term> {
        let s = raw.trim_matches([' ', '\t', '\n', '\r']);
        Some(match self {
            Upper => Literal::new_simple_literal(raw.to_uppercase()).into(),
            Lower => Literal::new_simple_literal(raw.to_lowercase()).into(),
            Length => Literal::from(raw.chars().count() as i64).into(),
            Integer => Literal::from(s.parse::<i64>().ok()?).into(),
            Boolean => Literal::from(match s {
                "1" | "true" => true,
                "0" | "false" => false,
                _ => return None,
            })
            .into(),
            Decimal => Literal::new_typed_literal(decimal(s)?, xsd::DECIMAL).into(),
            Float | Double => {
                let dt = if self == Float {
                    xsd::FLOAT
                } else {
                    xsd::DOUBLE
                };
                Literal::new_typed_literal(floating(s, self == Float)?, dt).into()
            }
            DateTime => {
                sparq_core::temporal::ExactTimeline::parse_datetime(s)?;
                Literal::new_typed_literal(s, xsd::DATE_TIME).into()
            }
            Iri => NamedNode::new(raw).ok()?.into(),
            Bytes | Tail => return None,
        })
    }
}

// Apply the engine's exact decimal capacity before normalizing trailing
// zeroes. In particular a negative zero loses its sign, and i128::MIN fits.
fn decimal(s: &str) -> Option<String> {
    if !sparq_core::numeric_literal_valid(s, xsd::DECIMAL.as_str()) {
        return None;
    }
    let mantissa = s.replace('.', "").parse::<i128>().ok()?;
    let unsigned = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let whole = whole.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    Some(format!(
        "{}{}.{}",
        if mantissa < 0 { "-" } else { "" },
        if whole.is_empty() { "0" } else { whole },
        if fraction.is_empty() { "0" } else { fraction }
    ))
}

fn floating(s: &str, single: bool) -> Option<String> {
    if s.parse::<i64>().is_ok() {
        return Some(s.to_owned());
    }
    let v = sparq_core::parse_xsd_f64(s)?;
    if v.is_nan() {
        return (s == "NaN").then(|| s.to_owned());
    }
    // Round directly from decimal to single precision.
    let (infinite, formatted) = if single && v.is_finite() {
        let f = s.parse::<f32>().ok()?;
        (f.is_infinite(), format!("{f:E}"))
    } else {
        (v.is_infinite(), format!("{v:E}"))
    };
    Some(if !infinite {
        formatted
    } else if v.is_sign_negative() {
        "-INF".into()
    } else {
        "INF".into()
    })
}

/// Bind the exact N-Triples spelling. Reserve zero for expression errors.
pub fn identity(term: Option<&Term>) -> Fr {
    let Some(term) = term else { return Fr::from(0) };
    let spelling = term.to_string();
    let digest = Sha256::new_with_prefix(b"TXTTERM1")
        .chain_update((spelling.len() as u64).to_be_bytes())
        .chain_update(spelling)
        .finalize();
    Fr::from_be_bytes_mod_order(&digest[..30]) + Fr::from(1)
}

/// FF cannot occur in UTF-8. It distinguishes trailing or leading NUL
/// from padding. The last chunk contains just the remaining bytes.
pub fn pack(s: &str, tail: bool) -> Option<[Fr; WORDS]> {
    let mut buf = [0xff; WIDE_TEXT_BYTES];
    let free = buf.len().checked_sub(s.len())?;
    let start = if tail { free } else { 0 };
    buf[start..start + s.len()].copy_from_slice(s.as_bytes());
    let mut out = [Fr::from(0); WORDS];
    for (word, bytes) in out.iter_mut().zip(buf.chunks(CHUNK)) {
        *word = Fr::from_be_bytes_mod_order(bytes);
    }
    Some(out)
}

#[derive(Clone, Default)]
pub struct Columns {
    pub roots: [Fr; VIEWS.len()],
    /// Row-major field words for each view. Unoccupied rows contain zeros.
    pub data: [Vec<Fr>; VIEWS.len()],
}

impl Columns {
    pub(super) fn push(&mut self, s: &str) {
        for view in VIEWS {
            let data = &mut self.data[view as usize];
            match view {
                Bytes | Tail => data.extend(pack(s, view == Tail).expect("bounded name")),
                _ => data.push(identity(view.map(s).as_ref())),
            }
        }
    }

    /// Digest every view. In the `registry` suite the place of a root among
    /// the signed ones names the view, and a used row has a used image.
    pub(super) fn finish(&mut self, registry: bool) {
        for view in VIEWS {
            let i = view as usize;
            let data = &mut self.data[i];
            let count = data.len() / view.width();
            let mut words = vec![DOMAIN.into(), Fr::from(i as u64), Fr::from(count as u64)];
            data.resize(ROWS * view.width(), Fr::from(0));
            words.extend_from_slice(data);
            self.roots[i] = if registry {
                super::registry::chain(data)
            } else {
                hash(&words)
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{columns, poseidon::keypair_from_seed};

    #[test]
    fn signed_views_are_complete_separated_and_rebuilt() {
        assert_eq!(table::PAGES[PAGE].0, table::NAME);
        let vc = "https://www.w3.org/2018/credentials#";
        let document = format!(
            r#"<urn:c> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{vc}VerifiableCredential> .
<urn:c> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{}> .
<urn:c> <{vc}issuer> <urn:i> .
<urn:c> <{vc}credentialSubject> <urn:s> .
<urn:s> <{}> "ß" .
<urn:t> <{}> "SS" .
"#,
            columns::LICENCE,
            table::NAME,
            table::NAME
        );
        let issue = |schema, s: &str| {
            columns::issue_for(
                schema,
                s,
                "urn:key",
                &keypair_from_seed(&[1; 32]),
                [3; 32],
                Default::default(),
            )
        };
        let credential = issue(columns::TEXT_SCHEMA, &document).unwrap();
        let opened = columns::open(&credential).unwrap();
        let message = |opening: &columns::Opening| {
            opening
                .message(&credential.method, credential.key, &credential.salt)
                .unwrap()
        };
        let signed = message(&opened);
        for (i, view) in VIEWS.iter().copied().enumerate() {
            assert_eq!(i, view as usize);
            let data = &opened.table.text.data[i];
            assert_eq!(data.len(), ROWS * view.width());
            assert!(data[2 * view.width()..].iter().all(|w| *w == Fr::from(0)));
            let mut words = vec![DOMAIN.into(), Fr::from(i as u64), Fr::from(2)];
            words.extend_from_slice(data);
            assert_eq!(hash(&words), opened.table.text.roots[i]);
            words[2] += Fr::from(1);
            assert_ne!(hash(&words), opened.table.text.roots[i]);
            let mut modified = opened.clone();
            modified.table.text.roots[i] += Fr::from(1);
            assert_ne!(message(&modified), signed);
        }
        assert_eq!(
            opened.table.text.data[Upper as usize][0],
            opened.table.text.data[Upper as usize][1]
        );
        assert_ne!(
            opened.table.text.data[Lower as usize][0],
            opened.table.text.data[Lower as usize][1]
        );
        let mut changed = credential.clone();
        changed.schema = columns::WIDE_SCHEMA;
        assert!(columns::open(&changed).is_err());
        let mut changed = credential;
        changed.document = changed.document.replace('ß', "ss");
        assert!(columns::open(&changed).is_err());
        let legacy = columns::open(&issue(columns::WIDE_SCHEMA, &document).unwrap()).unwrap();
        assert_eq!(legacy.table.roots, opened.table.roots);
        assert_eq!(
            legacy.table.signed_roots(legacy.schema).count(),
            table::PAGES.len()
        );
        assert_eq!(
            opened.table.signed_roots(opened.schema).count(),
            table::PAGES.len() + VIEWS.len()
        );
        assert!(issue(
            columns::TEXT_SCHEMA,
            &document.replace('ß', &"é".repeat(64))
        )
        .is_ok());
        assert!(issue(
            columns::TEXT_SCHEMA,
            &document.replace('ß', &"é".repeat(65))
        )
        .is_err());
        for tail in [false, true] {
            assert_ne!(pack("", tail), pack("\0", tail));
            assert_ne!(pack("a", tail), pack("a\0", tail));
            assert!(pack(&"x".repeat(129), tail).is_none());
        }
    }
}

#[cfg(test)]
mod vectors {
    use super::*;
    use crate::{columns, poseidon::keypair_from_seed};
    use serde_json::Value;

    #[test]
    fn pinned_name_view_identities_roots_and_messages() {
        assert_eq!(char::UNICODE_VERSION, UNICODE_VERSION);
        let vectors: Value = serde_json::from_str(include_str!("text/name_views.json")).unwrap();
        let vc = "https://www.w3.org/2018/credentials#";
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        let key = keypair_from_seed(&[1; 32]);
        for vector in vectors.as_array().unwrap() {
            let mut doc=format!("<urn:c> <{ty}> <{vc}VerifiableCredential> .\n<urn:c> <{ty}> <{}> .\n<urn:c> <{vc}issuer> <urn:i> .\n<urn:c> <{vc}credentialSubject> <urn:s> .\n",columns::LICENCE);
            for (n, s) in vector["names"].as_array().unwrap().iter().enumerate().rev() {
                doc += &format!(
                    "<urn:n{n:02}> <https://schema.org/name> {} .\n",
                    Literal::new_simple_literal(s.as_str().unwrap())
                );
            }
            for (schema, roots, message) in [
                (columns::TEXT_SCHEMA, "roots", "message"),
                (
                    columns::REFERENCE_SCHEMA,
                    "reference_roots",
                    "reference_message",
                ),
            ] {
                let Some(expected) = vector[roots].as_array() else {
                    assert_eq!(schema, columns::REFERENCE_SCHEMA);
                    continue;
                };
                let credential =
                    columns::issue_for(schema, &doc, "urn:key", &key, [3; 32], Default::default())
                        .unwrap();
                let opening = columns::open(&credential).unwrap();
                let table = &opening.table;
                if schema == columns::TEXT_SCHEMA {
                    // Each triple is a view index, row index and fixed term identity.
                    for id in vector["identities"].as_array().into_iter().flatten() {
                        let (i, k) = (
                            id[0].as_u64().unwrap() as usize,
                            id[1].as_u64().unwrap() as usize,
                        );
                        assert_eq!(
                            id[2],
                            table.text.data[i][k].to_string(),
                            "view {i}, input {}",
                            vector["names"][k]
                        );
                    }
                }
                let actual = table
                    .signed_roots(schema)
                    .skip(table::PAGES.len())
                    .map(|x| x.to_string())
                    .collect::<Vec<_>>();
                assert_eq!(*expected, actual);
                assert_eq!(
                    vector[message],
                    opening
                        .message("urn:key", credential.key, &credential.salt)
                        .unwrap()
                        .to_string()
                );
            }
        }
    }
}
