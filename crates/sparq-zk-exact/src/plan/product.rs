//! A monotone final product has a public inverse interval. Bind the exact
//! RDF datatype and both ends of that interval for each released run.
//! No operand, sign of a square root or dictionary position is released.
use super::*;
use ark_bn254::Fr;
use oxrdf::{vocab::xsd, Literal};
use sparq_substrate::numeric::{as_numeric, fmt_xsd_double, ArithOp, Dec, Num};
use table::{DEC, DEC_ZERO, INT};

pub(super) const LIMIT: i128 = 1 << 123;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Product {
    pub page: usize,
    // Exact factor bits distinguish the two signed zeroes. None is x*x.
    factor: Option<u64>,
}

pub(super) fn lower(pattern: &mut G, profile: u64) -> Option<Product> {
    let G::Project { inner, variables } = pattern else {
        return None;
    };
    let G::Extend {
        inner,
        expression,
        variable,
    } = inner.as_mut()
    else {
        return None;
    };
    if variables.as_slice() != std::slice::from_ref(variable) {
        return None;
    }
    let G::Bgp { patterns } = inner.as_ref() else {
        return None;
    };
    let [triple] = patterns.as_slice() else {
        return None;
    };
    let (T::Variable(s), N::NamedNode(p), T::Variable(v)) =
        (&triple.subject, &triple.predicate, &triple.object)
    else {
        return None;
    };
    if s == v || !table::quantity(p.as_str(), profile) {
        return None;
    }
    let page = PAGES.iter().position(|(name, _)| *name == p.as_str())?;
    let E::Multiply(a, b) = expression else {
        return None;
    };
    let input = E::Variable(v.clone());
    let other = if **a == input {
        b.as_ref()
    } else if **b == input {
        a.as_ref()
    } else {
        return None;
    };
    let factor = match other {
        E::Literal(l) => {
            let Num::Double(d) = as_numeric(l)? else {
                return None;
            };
            if !d.is_finite() {
                return None;
            }
            Some(d.to_bits())
        }
        e if *e == input => None,
        _ => return None,
    };
    *expression = input;
    Some(Product { page, factor })
}

impl Product {
    pub fn square(self) -> bool {
        self.factor.is_none()
    }

    pub fn apply(self, source: &Term) -> Result<Term> {
        let Term::Literal(l) = source else {
            return Err(Error::Encoding);
        };
        let x = as_numeric(l).ok_or(Error::Encoding)?;
        let y = self
            .factor
            .map_or(x, |bits| Num::Double(f64::from_bits(bits)));
        let n = x.narrow_binop(y, ArithOp::Mul).ok_or(Error::Encoding)?;
        let mut lexical = n.lexical();
        if let Num::Dec(_) = n {
            if let Some(point) = lexical.find('.') {
                lexical.truncate(lexical.trim_end_matches('0').len().max(point + 2));
            }
        }
        Ok(Literal::new_typed_literal(lexical, n.datatype()).into())
    }

    // Find the complete preimage on the signed fixed-point lattice. Decimal
    // -> binary64 is one rounding. Multiplication rounds a second time.
    // The square is monotone on magnitudes. A negative factor reverses
    // total order, including -0 and +0 after underflow.
    fn interval(self, result: f64) -> Result<(i128, i128)> {
        let factor = self.factor.map(f64::from_bits);
        let start = if self.square() { 0 } else { 1 - LIMIT };
        let cmp = |mant| {
            let v = Dec { mant, scale: 18 }.f64();
            let order = (v * factor.unwrap_or(v)).total_cmp(&result);
            if factor.is_some_and(f64::is_sign_negative) {
                order.reverse()
            } else {
                order
            }
        };
        let boundary = |after: bool| {
            let (mut left, mut right) = (start, LIMIT);
            while left < right {
                let mid = left + (right - left) / 2;
                let c = cmp(mid);
                if c.is_lt() || (after && c.is_eq()) {
                    left = mid + 1;
                } else {
                    right = mid;
                }
            }
            left
        };
        let lo = boundary(false);
        if lo == LIMIT || !cmp(lo).is_eq() {
            return Err(Error::Encoding);
        }
        Ok((lo, boundary(true) - 1))
    }

    pub fn target(self, cell: Option<&Term>) -> Result<[Fr; 3]> {
        let Some(Term::Literal(l)) = cell else {
            return Err(Error::Encoding);
        };
        let s = l.value();
        let (kind, lo, hi) = if l.datatype() == xsd::DOUBLE {
            let d = sparq_core::parse_xsd_f64(s).ok_or(Error::Encoding)?;
            if d.is_nan() || fmt_xsd_double(d) != s {
                return Err(Error::Encoding);
            }
            let (lo, hi) = self.interval(d)?;
            (promotion::DOUBLE, lo, hi)
        } else if self.square() && (l.datatype() == xsd::INTEGER || l.datatype() == xsd::DECIMAL) {
            // Once trailing zeroes are removed a perfect square has even
            // scale. A fractional input keeps at least one decimal place.
            let d = Dec::parse(s).ok_or(Error::Encoding)?;
            if d.mant < 0 || d.scale > 36 || d.scale % 2 != 0 {
                return Err(Error::Encoding);
            }
            let n = d.mant.isqrt();
            if n * n != d.mant {
                return Err(Error::Encoding);
            }
            let mut spelling = d.lexical();
            let kind = if l.datatype() == xsd::INTEGER {
                if d.scale != 0 || d.mant > i64::MAX.into() {
                    return Err(Error::Encoding);
                }
                INT
            } else if s.contains('.') {
                if d.scale == 0 {
                    spelling.push_str(".0");
                }
                DEC
            } else {
                DEC_ZERO
            };
            let root = n * 10_i128.pow(18 - d.scale / 2);
            if spelling != s || root >= LIMIT {
                return Err(Error::Encoding);
            }
            (kind, root, root)
        } else {
            return Err(Error::Encoding);
        };
        Ok([Fr::from(kind), Fr::from(lo), Fr::from(hi)])
    }
}
