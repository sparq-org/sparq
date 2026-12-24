//! Only integral, finite binary64 values arising from checked integer
//! arithmetic use this interval. They share the exact fixed-point comparison
//! key. The discriminator is below every nonempty packed language tag.
use super::table::{numeric_base, LANG_BASE, OFFSET, SCALE};
use ark_bn254::Fr;
use oxrdf::{vocab::xsd, Literal, Term};

pub(super) const DOUBLE: u64 = LANG_BASE;

pub(super) fn base() -> Fr {
    numeric_base() + Fr::from(OFFSET) * Fr::from(7)
}

pub(super) fn literal(n: i128) -> Term {
    // Match the engine's shortest integral or scientific representation.
    let d = n as f64;
    let s = if d.abs() < 1e15 {
        n.to_string()
    } else {
        let mut s = format!("{d:E}");
        if !s.contains('.') {
            s.insert_str(s.find('E').expect("scientific notation"), ".0");
        }
        s
    };
    Literal::new_typed_literal(s, xsd::DOUBLE).into()
}

// Use the same injective encoding for parameters and released cells. Other
// spellings (including negative zero) retain their disjoint RDF identity.
// This does not extend the set of accepted issuer datatypes.
pub(super) fn encode(t: &Term) -> Result<[Fr; 3], sparq_merkle_suite::Error> {
    if let Term::Literal(l) = t {
        if l.datatype() == xsd::DOUBLE {
            if let Ok(d) = l.value().parse::<f64>() {
                let n = d as i128;
                if let Some(v) = n.checked_mul(SCALE) {
                    if v.unsigned_abs() < 1 << 125 && d == n as f64 && &literal(n) == t {
                        return Ok([base() + Fr::from(v), Fr::from(DOUBLE), Fr::from(v)]);
                    }
                }
            }
        }
    }
    super::table::encode(t)
}
