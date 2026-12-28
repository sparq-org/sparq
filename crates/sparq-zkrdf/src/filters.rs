//! Ordered signed terms and comparison bounds. Different lexical forms and
//! datatypes must remain distinct as RDF terms even when their values compare equal.
use crate::range::{Bounds, Kind};
use crate::{Error, Profile, Result};
use oxrdf::{vocab::xsd, Literal, Variable};
use oxsdatatypes::{Date, DateTime};
use spargebra::algebra::{Expression as Expr, Function};
use std::collections::BTreeMap;

const TICKS: i64 = 4096;

// Reserve a block per UTC second. Offset, zero-offset spelling and datatype
// distinguish the terms inside the block. Accept only whole-second zoned forms
// that round-trip, so fractional values and alternate spellings cannot alias.
fn timestamp(lit: &Literal) -> Option<i64> {
    let text = lit.value();
    if !matches!(text.len(), 20 | 25) {
        return None;
    }
    let dt: DateTime = text.parse().ok()?;
    if !(1..=9999).contains(&dt.year()) {
        return None;
    }
    let offset = i16::from_be_bytes(dt.timezone_offset()?.to_be_bytes());
    let canonical = dt.to_string();
    let tag = if canonical == text {
        i64::from(offset) + 840
    } else {
        let utc = canonical.strip_suffix('Z')?;
        match text.strip_prefix(utc)? {
            "+00:00" => 1681,
            "-00:00" => 1682,
            _ => return None,
        }
    };
    let seconds: i64 = dt
        .checked_sub("1970-01-01T00:00:00Z".parse::<DateTime>().ok()?)?
        .as_seconds()
        .to_string()
        .parse()
        .ok()?;
    let datatype = if lit.datatype() == xsd::DATE_TIME_STAMP {
        TICKS / 2
    } else {
        0
    };
    seconds.checked_mul(TICKS)?.checked_add(tag + datatype)
}

pub(crate) fn number(lit: &Literal) -> Option<(Kind, i64)> {
    let value = lit.value();
    match lit.datatype() {
        t if t == xsd::INTEGER => {
            let x: i64 = value.parse().ok()?;
            (x.to_string() == value).then_some((Kind::Integer, x))
        }
        t if t == xsd::UNSIGNED_INT => {
            let x: u32 = value.parse().ok()?;
            (x.to_string() == value).then_some((Kind::UnsignedInt, x.into()))
        }
        t if t == xsd::DATE_TIME || t == xsd::DATE_TIME_STAMP => {
            Some((Kind::DateTime, timestamp(lit)?))
        }
        t if t == xsd::DATE && value.len() == 10 => {
            let date: Date = value.parse().ok()?;
            if date.year() <= 0 || date.timezone().is_some() || date.to_string() != value {
                return None;
            }
            Some((
                Kind::Date,
                date.checked_sub("1970-01-01".parse::<Date>().ok()?)?.days(),
            ))
        }
        _ => None,
    }
}

fn bound(lit: &Literal, profile: Profile) -> Option<(Kind, i64)> {
    if profile == Profile::TypedMatches
        && matches!(lit.datatype(), xsd::DATE_TIME | xsd::DATE_TIME_STAMP)
    {
        // A public comparison uses the instant, including end-of-day
        // midnight. The request still binds the original spelling. Signed
        // slots need the injective representation in timestamp() above.
        let text = lit.value();
        if text.get(10..11) != Some("T") || text.starts_with("0000") || text.contains('.') {
            return None;
        }
        let instant = sparq_core::temporal::Timeline::parse_datetime(text)?;
        let seconds = instant.secs.checked_sub(instant.tz?)?;
        return Some((Kind::DateTime, seconds.checked_mul(TICKS)?));
    }
    if let Some((kind, x)) = number(lit) {
        return Some((kind.family(), x));
    }
    // The concrete comparison implementation also accepts the following
    // integer subtypes as constants. Validate the XSD facet before widening.
    let x = lit.value().parse::<i64>().ok()?;
    let valid = match lit.datatype() {
        // Query constants compare by value. Signed RDF slots above still
        // require canonical lexical forms to retain term identity.
        xsd::INTEGER => true,
        xsd::UNSIGNED_INT => u32::try_from(x).is_ok(),
        xsd::INT => i32::try_from(x).is_ok(),
        xsd::SHORT => i16::try_from(x).is_ok(),
        xsd::BYTE => i8::try_from(x).is_ok(),
        xsd::UNSIGNED_SHORT => u16::try_from(x).is_ok(),
        xsd::UNSIGNED_BYTE => u8::try_from(x).is_ok(),
        xsd::NON_NEGATIVE_INTEGER => x >= 0,
        xsd::POSITIVE_INTEGER => x > 0,
        _ => false,
    };
    valid.then_some((Kind::Integer, x))
}

// A space after the sign can produce a separate unary operator.
// Parse the signed lexical form as a whole, including i64::MIN.
fn constant(expr: &Expr, profile: Profile) -> Option<(Kind, i64)> {
    let legacy = !profile.is_matches();
    match expr {
        Expr::Literal(lit) if legacy => {
            number(lit).filter(|(kind, _)| matches!(kind, Kind::Integer | Kind::Date))
        }
        Expr::Literal(lit) => bound(lit, profile),
        Expr::FunctionCall(Function::Custom(iri), args)
            if !legacy && matches!(iri.as_ref(), xsd::INTEGER | xsd::DATE_TIME | xsd::DATE) =>
        {
            let [Expr::Literal(lit)] = args.as_slice() else {
                return None;
            };
            if lit.datatype() == xsd::STRING {
                return bound(
                    &Literal::new_typed_literal(lit.value(), iri.clone()),
                    profile,
                );
            }
            if profile != Profile::TypedMatches {
                return None;
            }
            // Check the input facet before widening. Only casts preserving
            // the integer or UTC instant can use the source bound unchanged.
            let value = bound(lit, profile)?;
            match (iri.as_ref(), value.0) {
                (xsd::INTEGER, Kind::Integer) | (xsd::DATE_TIME, Kind::DateTime) => Some(value),
                _ => None,
            }
        }
        // The first ASK method has no unary operator.
        Expr::UnaryMinus(inner) | Expr::UnaryPlus(inner) if !profile.is_v1() => {
            let Expr::Literal(lit) = &**inner else {
                return None;
            };
            if lit.datatype() != xsd::INTEGER || !lit.value().bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let sign = if matches!(expr, Expr::UnaryMinus(_)) {
                "-"
            } else {
                ""
            };
            Some((
                Kind::Integer,
                format!("{sign}{}", lit.value()).parse().ok()?,
            ))
        }
        _ => None,
    }
}

pub(crate) fn filters(
    expr: &Expr,
    profile: Profile,
    ranges: &mut BTreeMap<Variable, Bounds>,
) -> Result<()> {
    let (left, right, lower, strict) = match expr {
        Expr::And(a, b) => {
            filters(a, profile, ranges)?;
            return filters(b, profile, ranges);
        }
        Expr::Greater(a, b) => (a, b, true, true),
        Expr::GreaterOrEqual(a, b) | Expr::Equal(a, b) => (a, b, true, false),
        Expr::Less(a, b) => (a, b, false, true),
        Expr::LessOrEqual(a, b) => (a, b, false, false),
        Expr::Not(_) | Expr::Exists(_) => return Err(Error::AbsenceDependent),
        _ => return Err(Error::UnsupportedComparison),
    };
    let (var, literal, lower) = match (&**left, &**right) {
        (Expr::Variable(v), l) => (v, l, lower),
        (l, Expr::Variable(v)) => (v, l, !lower),
        _ => return Err(Error::UnsupportedComparison),
    };
    let (mut kind, x) = constant(literal, profile).ok_or(Error::UnsupportedComparison)?;
    if !profile.is_matches() && kind == Kind::Integer {
        kind = Kind::LegacyInteger;
    }
    let range = ranges.entry(var.clone()).or_insert(Bounds {
        kind,
        lo: i64::MIN,
        hi: i64::MAX,
    });
    if range.kind != kind {
        return Err(Error::UnsupportedComparison);
    }
    // An inclusive comparison includes every representation at this
    // instant. A strict comparison skips the entire block in either direction.
    let (first, last) = if kind == Kind::DateTime {
        let first = x.div_euclid(TICKS) * TICKS;
        (first, first + TICKS - 1)
    } else {
        (x, x)
    };
    if lower || matches!(expr, Expr::Equal(..)) {
        let lo = if strict {
            last.checked_add(1).ok_or(Error::UnsupportedComparison)?
        } else {
            first
        };
        range.lo = range.lo.max(lo);
    }
    if !lower || matches!(expr, Expr::Equal(..)) {
        let hi = if strict {
            first.checked_sub(1).ok_or(Error::UnsupportedComparison)?
        } else {
            last
        };
        range.hi = range.hi.min(hi);
    }
    if range.lo > range.hi {
        return Err(Error::UnsupportedComparison);
    }
    Ok(())
}

// A type error discards only its mapping. Refuse a comparable numeric or
// temporal domain for which we cannot prove the requested bounds.
pub(crate) fn satisfies(
    lit: &Literal,
    bounds: Bounds,
    public: impl FnOnce() -> bool,
) -> Result<bool> {
    if let Some((kind, value)) = number(lit) {
        if bounds.kind == Kind::LegacyInteger {
            if kind == Kind::UnsignedInt {
                return Err(Error::UnsupportedComparison);
            }
            return Ok(kind == Kind::Integer && (bounds.lo..=bounds.hi).contains(&value));
        }
        return Ok(kind.family() == bounds.kind && (bounds.lo..=bounds.hi).contains(&value));
    }
    // A typed VALUES cell or static BIND with no signed occurrence
    // compares as a query constant. Keep its original term in the row.
    if matches!(bounds.kind, Kind::DateTime | Kind::Integer) && public() {
        if let Some((kind, value)) = bound(lit, Profile::TypedMatches) {
            return Ok(kind == bounds.kind && (bounds.lo..=bounds.hi).contains(&value));
        }
    }
    let t = lit.datatype();
    let comparable = match bounds.kind {
        Kind::LegacyInteger | Kind::Integer | Kind::UnsignedInt => {
            sparq_core::numeric_literal_valid(lit.value(), t.as_str())
        }
        Kind::Date => t == xsd::DATE && lit.value().parse::<Date>().is_ok(),
        Kind::DateTime => {
            matches!(t, xsd::DATE_TIME | xsd::DATE_TIME_STAMP)
                && lit
                    .value()
                    .parse::<DateTime>()
                    .is_ok_and(|d| t != xsd::DATE_TIME_STAMP || d.timezone().is_some())
        }
    };
    if comparable {
        Err(Error::UnsupportedComparison)
    } else {
        Ok(false)
    }
}
