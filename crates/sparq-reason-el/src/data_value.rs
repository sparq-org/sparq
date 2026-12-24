//! The data value of a literal, for matching `owl:hasKey` data keys (`abox` + `cdomain`).
//!
//! The Direct Semantics key condition asks for ONE value that both individuals have, so equality
//! here is IDENTITY in the OWL 2 datatype map, not the XSD `=` operator: exact numerics,
//! `xsd:float` and `xsd:double` are disjoint value spaces, `-0.0` is not `0.0`, `NaN` is itself,
//! and two spellings of one instant in different timezone offsets are different values.

use oxrdf::vocab::xsd;
use sparq_core::dict::{is_inline, Dict, Id, TermParts, INLINE_BASE};
use sparq_core::exact_numeric_literal_valid;
use sparq_core::temporal::Timeline;
use sparq_substrate::numeric::{parse_xsd_f32, parse_xsd_f64, split_decimal};
use std::borrow::Cow;

/// Two literals with a `DataValue` denote the same OWL 2 data value iff these are equal.
#[derive(PartialEq, Eq, Hash)]
pub(crate) enum DataValue<'d> {
    /// An integer or decimal of any magnitude, without insignificant zeros.
    Exact {
        negative: bool,
        int: Cow<'d, str>,
        frac: &'d str,
    },
    /// By bit pattern, with one `NaN`.
    Double(u64),
    /// By bit pattern, with one `NaN`.
    Float(u32),
    Boolean(bool),
    /// Local seconds, fraction digits without trailing zeros, and timezone offset.
    DateTime {
        secs: i64,
        frac: &'d str,
        tz: Option<i64>,
    },
}

/// The value of the literal `id`, or `None` for an ill-typed literal and for a datatype not
/// compared by value (strings and language-tagged strings included: there a term IS its value,
/// save for the string-derived datatypes). Such a literal can only be matched as a term.
pub(crate) fn data_value(dict: &Dict, id: Id) -> Option<DataValue<'_>> {
    if is_inline(id) {
        let int = (id - INLINE_BASE).to_string();
        // Zero has no significant digits, as `split_decimal` has it.
        let int = Cow::Owned(if int == "0" { String::new() } else { int });
        return Some(DataValue::Exact {
            negative: false,
            int,
            frac: "",
        });
    }
    let TermParts::Lit {
        value,
        datatype,
        lang: None,
    } = dict.term_parts(id)
    else {
        return None;
    };
    if exact_numeric_literal_valid(value, datatype) {
        let (sign, int, frac) = split_decimal(value)?;
        let negative = sign && !(int.is_empty() && frac.is_empty());
        return Some(DataValue::Exact {
            negative,
            int: Cow::Borrowed(int),
            frac,
        });
    }
    if datatype == xsd::DOUBLE.as_str() {
        let d = parse_xsd_f64(value)?;
        return Some(DataValue::Double(
            if d.is_nan() { f64::NAN } else { d }.to_bits(),
        ));
    }
    if datatype == xsd::FLOAT.as_str() {
        let f = parse_xsd_f32(value)?;
        return Some(DataValue::Float(
            if f.is_nan() { f32::NAN } else { f }.to_bits(),
        ));
    }
    if datatype == xsd::BOOLEAN.as_str() {
        return match value {
            "true" | "1" => Some(DataValue::Boolean(true)),
            "false" | "0" => Some(DataValue::Boolean(false)),
            _ => None,
        };
    }
    let stamp = datatype == xsd::DATE_TIME_STAMP.as_str();
    if stamp || datatype == xsd::DATE_TIME.as_str() {
        let Timeline { secs, tz, .. } = Timeline::parse_datetime(value)?;
        if stamp && tz.is_none() {
            return None;
        }
        let frac = value.split_once('.').map_or("", |(_, rest)| {
            let end = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            rest[..end].trim_end_matches('0')
        });
        return Some(DataValue::DateTime { secs, frac, tz });
    }
    None
}
