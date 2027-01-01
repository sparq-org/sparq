//! Independent readings of the filters covered by reviewed differential classes.

use crate::term::{
    effective_datatype, term_equal_rdf, trim_xsd, Term, RDF_LANGSTRING, XSD, XSD_BOOLEAN, XSD_STRING,
};
use crate::{numeric_equal, parse_numeric, NumericValue};

/// An unmodelled pair must never be mistaken for a cross-family type error.
#[derive(Debug, PartialEq, Eq)]
pub enum Equality {
    Value(bool),
    CrossFamily,
}

enum Operand<'a> {
    Number(NumericValue),
    String(&'a str),
    Boolean(bool),
}

fn operand(t: &Term) -> Option<Operand<'_>> {
    let Term::Literal {
        lexical,
        datatype,
        lang,
    } = t
    else {
        return None;
    };
    let dt = effective_datatype(datatype, lang);
    match dt {
        XSD_STRING => Some(Operand::String(lexical)),
        XSD_BOOLEAN => match trim_xsd(lexical) {
            "true" | "1" => Some(Operand::Boolean(true)),
            "false" | "0" => Some(Operand::Boolean(false)),
            _ => None,
        },
        _ => parse_numeric(lexical, dt).map(Operand::Number),
    }
}

/// SPARQL 1.1 §§17.3, 17.4.1.7 for the generated numeric, string and boolean columns.
/// Different literal families raise an error for both `=` and `!=`. Return `None` outside
/// the model, so an unsupported comparison cannot authorize a divergence.
pub fn filter_equality(a: &Term, b: &Term) -> Option<Equality> {
    use Equality::{CrossFamily, Value};
    use Operand::{Boolean, Number, String};

    if !matches!((a, b), (Term::Literal { .. }, Term::Literal { .. })) {
        return Some(Value(term_equal_rdf(a, b)));
    }
    Some(match (operand(a), operand(b)) {
        (Some(Number(x)), Some(Number(y))) => Value(numeric_equal(&x, &y)),
        (Some(String(x)), Some(String(y))) => Value(x == y),
        (Some(Boolean(x)), Some(Boolean(y))) => Value(x == y),
        (Some(_), Some(_)) => CrossFamily,
        _ if term_equal_rdf(a, b) => Value(true),
        _ => return None,
    })
}

/// XPath numeric comparisons with NaN are false. Keep that reason separate from
/// an ordinary false result so the caller can check a proposed NaN departure.
#[derive(Debug, PartialEq, Eq)]
pub enum GreaterThan {
    Value(bool),
    NaN,
}

/// Compare a float or double with a decimal of the form `N.0`. Every i16 is
/// representable exactly in either promoted type.
pub fn float_greater_than(term: &Term, n: i16) -> Option<GreaterThan> {
    let Term::Literal {
        lexical,
        datatype,
        lang: None,
    } = term
    else {
        return None;
    };
    let NumericValue::Double(x) = parse_numeric(lexical, datatype)? else {
        return None;
    };
    Some(if x.is_nan() {
        GreaterThan::NaN
    } else if datatype.strip_prefix(XSD) == Some("float") {
        GreaterThan::Value(x as f32 > f32::from(n))
    } else {
        GreaterThan::Value(x > f64::from(n))
    })
}

/// The exact pattern `REGEX(STR(?name), "^nm[0-k]$")`, with one ASCII digit k.
/// STR keeps the lexical form of both plain and language-tagged strings.
pub fn name_matches_range(term: &Term, k: u8) -> Option<bool> {
    let Term::Literal {
        lexical,
        datatype,
        lang,
    } = term
    else {
        return None;
    };
    if k > 9
        || !matches!(
            effective_datatype(datatype, lang),
            XSD_STRING | RDF_LANGSTRING
        )
    {
        return None;
    }
    Some(matches!(lexical.as_bytes(), [b'n', b'm', d] if (b'0'..=b'0' + k).contains(d)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(local: &str, lexical: &str) -> Term {
        Term::Literal {
            lexical: lexical.into(),
            datatype: format!("{XSD}{local}"),
            lang: None,
        }
    }

    #[test]
    fn filters_distinguish_errors_unknowns_and_values() {
        use Equality::{CrossFamily, Value};
        let int = lit("integer", "9007199254740993");
        assert_eq!(
            filter_equality(&int, &lit("string", "1")),
            Some(CrossFamily)
        );
        assert_eq!(
            filter_equality(&lit("boolean", "1"), &int),
            Some(CrossFamily)
        );
        assert_eq!(
            filter_equality(&int, &lit("integer", "9007199254740992")),
            Some(Value(false))
        );
        assert_eq!(
            filter_equality(&int, &lit("decimal", "9007199254740993.0")),
            Some(Value(true))
        );
        assert_eq!(filter_equality(&int, &lit("date", "2001-01-01")), None);
        assert_eq!(filter_equality(&int, &lit("integer", "abc")), None);
        assert_eq!(
            filter_equality(&lit("boolean", "0"), &lit("boolean", "false")),
            Some(Value(true))
        );
        let nan = lit("double", "NaN");
        assert_eq!(filter_equality(&nan, &nan), Some(Value(false)));
        let iri = Term::Iri("urn:x".into());
        assert_eq!(
            filter_equality(&iri, &Term::Blank("b".into())),
            Some(Value(false))
        );
    }

    #[test]
    fn numeric_filter_separates_nan_from_false_and_unmodelled() {
        use GreaterThan::{NaN, Value};
        for (lexical, outcome) in [
            ("NaN", NaN),
            ("-INF", Value(false)),
            ("INF", Value(true)),
            ("-0.0E0", Value(false)),
            ("1E-3", Value(true)),
        ] {
            assert_eq!(
                float_greater_than(&lit("double", lexical), 0),
                Some(outcome)
            );
        }
        assert_eq!(
            float_greater_than(&lit("float", "1.00000001"), 1),
            Some(Value(false))
        );
        assert_eq!(
            float_greater_than(&lit("double", "1.00000001"), 1),
            Some(Value(true))
        );
        assert_eq!(float_greater_than(&lit("double", "bad"), -3), None);
        assert_eq!(float_greater_than(&lit("string", "NaN"), -3), None);
    }

    #[test]
    fn name_range_has_both_anchors_and_an_inclusive_upper_bound() {
        for s in ["nm0", "nm1", "nm2"] {
            assert_eq!(name_matches_range(&lit("string", s), 2), Some(true));
        }
        for s in ["nm3", "nm00", "nm", "nm1x", "xnm0", "nm١", "nm1\n"] {
            assert_eq!(name_matches_range(&lit("string", s), 2), Some(false));
        }
        let tagged = Term::Literal {
            lexical: "nm0".into(),
            datatype: RDF_LANGSTRING.into(),
            lang: Some("en".into()),
        };
        assert_eq!(name_matches_range(&tagged, 0), Some(true));
        assert_eq!(name_matches_range(&tagged, 10), None);
        assert_eq!(name_matches_range(&lit("integer", "2"), 2), None);
    }
}
