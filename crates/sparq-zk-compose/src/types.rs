//! Values that the modules and their callers share: field elements as hex text, comparison
//! operators, status lists and the terms of an answer.

use serde::{Deserialize, Serialize};
use sparq_zk::field::{field_from_hex_str_strict, field_to_hex, Fr};

/// Field hex with equality by field element and a canonical serialized form.
/// Deserialization preserves input text; malformed or out-of-range text compares
/// by raw spelling and is refused by [`Self::to_field`].
#[derive(Debug, Clone, Deserialize)]
#[serde(transparent)]
pub struct FieldHex(pub String);

impl PartialEq for FieldHex {
    fn eq(&self, other: &Self) -> bool {
        match (self.to_field(), other.to_field()) {
            (Some(a), Some(b)) => a == b,
            _ => self.0 == other.0,
        }
    }
}

impl Eq for FieldHex {}

impl Serialize for FieldHex {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.canonical())
    }
}

impl FieldHex {
    pub fn from_field(f: &Fr) -> Self {
        FieldHex(field_to_hex(f))
    }
    /// Parse back to a field element, refusing malformed or out-of-range hex.
    pub fn to_field(&self) -> Option<Fr> {
        field_from_hex_str_strict(&self.0)
    }
    /// Canonical hex for a field element, or the original text if it is invalid.
    /// Use this representation for string-keyed field sets and maps.
    pub fn canonical(&self) -> String {
        self.to_field()
            .map(|f| field_to_hex(&f))
            .unwrap_or_else(|| self.0.clone())
    }
}

#[cfg(test)]
mod field_hex_tests {
    use super::*;

    #[test]
    fn field_hex_values_and_wire_form() {
        let canonical = FieldHex::from_field(&Fr::from(0xabcu64));
        for text in ["abc", "0x0ABC", "0Xabc"] {
            let h: FieldHex = serde_json::from_str(&format!("\"{text}\"")).unwrap();
            assert_eq!(h.0, text, "deserialization preserves spelling");
            assert_eq!(h, canonical);
            assert_eq!(h.canonical(), canonical.0);
            assert_eq!(
                serde_json::to_string(&h).unwrap(),
                format!("\"{}\"", canonical.0)
            );
            let round_trip: FieldHex =
                serde_json::from_str(&serde_json::to_string(&h).unwrap()).unwrap();
            assert_eq!(round_trip, h);
            assert_eq!(round_trip.0, canonical.0);
        }
        assert_ne!(canonical, FieldHex("0xabd".into()));
        assert_eq!(
            FieldHex("0x0".into()),
            FieldHex::from_field(&Fr::from(0u64))
        );
        let invalid = [
            "bad hex",
            "BAD HEX",
            "0xz",
            "0xZ",
            "30644e72e131a029b85045b68181585d2833e84879b9709143e1f593f0000001",
        ];
        for (i, text) in invalid.iter().enumerate() {
            let h = FieldHex((*text).into());
            assert_eq!(h, h.clone());
            assert_eq!(h.to_field(), None);
            assert_eq!(h.canonical(), *text);
            assert_ne!(h, canonical);
            assert_ne!(h, FieldHex("0".into()));
            for other in &invalid[i + 1..] {
                assert_ne!(h, FieldHex((*other).into()));
            }
            let json = serde_json::to_string(&h).unwrap();
            assert_eq!(json, format!("\"{text}\""));
            assert_eq!(serde_json::from_str::<FieldHex>(&json).unwrap().0, *text);
        }
    }
}

/// SPARQL numeric comparison operator selector — mirrors the circuit globals
/// `OP_*` in `sparq_zk_compose_core::filter_int` (value = the `op` public
/// input).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

impl FilterOp {
    /// The `op` public-input value the circuit expects.
    pub fn code(self) -> u32 {
        match self {
            FilterOp::Lt => 0,
            FilterOp::Le => 1,
            FilterOp::Gt => 2,
            FilterOp::Ge => 3,
            FilterOp::Eq => 4,
            FilterOp::Ne => 5,
        }
    }
}

/// A copy of a status list in the manner of StatusList2021. A credential is live while the
/// bit at its index is unset.
///
/// A verifier decides with the copy that it fetched and authenticated itself. The signature of
/// an issuer covers the list, the index and the version, but not the bits, so a copy that comes
/// with a proof says nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusListSnapshot {
    /// IRI of the status list.
    pub status_list: String,
    /// Its version.
    pub version: u64,
    /// The raw status bitstring, LSB-first within each byte.
    pub bits: Vec<u8>,
}

impl StatusListSnapshot {
    /// The status bit at `index` (LSB-first within each byte). An out-of-range
    /// index reads as SET (revoked) — fail-closed: a credential whose index
    /// falls outside the disclosed snapshot is treated as not-proven-live.
    pub fn bit(&self, index: u64) -> bool {
        let byte = (index / 8) as usize;
        let off = (index % 8) as u32;
        match self.bits.get(byte) {
            Some(b) => (b >> off) & 1 == 1,
            None => true,
        }
    }
}

/// An IRI or a literal in a disclosed answer. A blank node has no name to disclose.
///
/// A verifier encodes the term itself ([`sparq_zk::encode::encode_term`]) and compares that with
/// the public inputs of the proof.
#[cfg(feature = "successful-results")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DisclosedTerm {
    /// An IRI (a `NamedNode`). `value` is the raw IRI (no `<>`).
    Iri {
        /// The IRI string.
        value: String,
    },
    /// A literal. Exactly one shape is well-formed: a plain literal (`value`
    /// only), a language-tagged literal (`value` + `language`, datatype implicitly
    /// `rdf:langString`), or a typed literal (`value` + `datatype`). A literal
    /// carrying BOTH a `language` and a non-`rdf:langString` `datatype` is
    /// malformed and rejected fail-closed (`to_term` returns `None`).
    Literal {
        /// The lexical value.
        value: String,
        /// The datatype IRI (typed literals; mutually exclusive with `language`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        datatype: Option<String>,
        /// The BCP-47 language tag (language-tagged literals).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
    },
}

#[cfg(feature = "successful-results")]
impl DisclosedTerm {
    /// Rebuild the `oxrdf::Term` (verifier-side) so the encoding can be
    /// recomputed. Returns `None` (fail-closed) on an unparseable IRI / datatype
    /// / language tag, or a literal that carries both a language and a
    /// non-`rdf:langString` datatype.
    pub fn to_term(&self) -> Option<oxrdf::Term> {
        const RDF_LANG_STRING: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";
        match self {
            DisclosedTerm::Iri { value } => oxrdf::NamedNode::new(value)
                .ok()
                .map(oxrdf::Term::NamedNode),
            DisclosedTerm::Literal {
                value,
                datatype,
                language,
            } => {
                let lit = match (datatype.as_deref(), language.as_deref()) {
                    (Some(dt), Some(_)) if dt != RDF_LANG_STRING => return None,
                    (_, Some(lang)) => {
                        oxrdf::Literal::new_language_tagged_literal(value, lang).ok()?
                    }
                    (Some(dt), None) => {
                        oxrdf::Literal::new_typed_literal(value, oxrdf::NamedNode::new(dt).ok()?)
                    }
                    (None, None) => oxrdf::Literal::new_simple_literal(value),
                };
                Some(oxrdf::Term::Literal(lit))
            }
        }
    }
}

/// One spelling for each field value. Text that is no field element only loses its case.
#[cfg(test)]
pub(crate) fn normalize_hex(h: &str) -> String {
    field_from_hex_str_strict(h).map_or_else(|| h.to_ascii_lowercase(), |f| field_to_hex(&f))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_op_codes_are_the_circuit_globals() {
        use FilterOp::*;
        assert_eq!(
            [Lt, Le, Gt, Ge, Eq, Ne].map(FilterOp::code),
            [0, 1, 2, 3, 4, 5]
        );
    }

    #[test]
    fn a_status_bit_is_lsb_first_and_reads_as_revoked_out_of_range() {
        let list = StatusListSnapshot {
            status_list: "http://ex/list".into(),
            version: 1,
            bits: vec![0b0000_0110, 0b0000_0001],
        };
        let set: Vec<u64> = (0..16).filter(|i| list.bit(*i)).collect();
        assert_eq!(set, [1, 2, 8]);
        assert!(list.bit(16));
        assert!(list.bit(999_999));
    }

    #[test]
    fn field_values_at_or_above_the_modulus_are_refused() {
        let modulus = "0x30644e72e131a029b85045b68181585d2833e84879b9709143e1f593f000000";
        let read = |last: char| FieldHex(format!("{modulus}{last}")).to_field();
        assert_eq!(field_to_hex(&read('0').unwrap()), format!("{modulus}0"));
        assert_eq!(read('1'), None);
        assert_eq!(read('2'), None);
        assert_eq!(FieldHex(String::new()).to_field(), None);
    }
}
