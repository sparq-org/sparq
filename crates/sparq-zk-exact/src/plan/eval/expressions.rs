//! Expression errors produce an unbound cell. The compiler validates
//! representable intervals before any wallet input is read.
use super::*;
use crate::plan::{Expr, Function};
use ark_ff::{BigInteger, Field, PrimeField};
use order::small_lt;
use oxrdf::{Literal, Term};
mod integral;
pub(super) mod text;

fn fixed(t: Term) -> Cell {
    let [id, kind, value] = encode(&t).expect("fixed term");
    Cell {
        id: Wire::Constant(id),
        kind: Wire::Constant(kind),
        value: Wire::Constant(value),
        sure: true,
    }
}
fn boolean(t: Truth) -> Result<Cell> {
    let b = Cell::choose(
        &t.1,
        &fixed(Literal::from(true).into()),
        &fixed(Literal::from(false).into()),
    )?;
    Cell::choose(&t.0, &b, &Cell::empty())
}
pub(super) fn truth(b: bool) -> Cell {
    fixed(Literal::from(b).into())
}
pub(super) fn zero() -> Cell {
    fixed(Literal::from(0).into())
}
fn integer(n: Wire) -> Result<Cell> {
    Cell::number(n * Fr::from(SCALE), Bit::FALSE, Bit::FALSE)
}
fn magnitude(v: &Wire) -> Result<(Wire, Bit)> {
    let bits = (v + Fr::from(1u128 << 125)).bounded_bits(126)?;
    let negative = !&bits[125];
    Ok((negative.select(&(constant(0) - v), v)?, negative))
}

// Divide nonnegative n < 2^250 by 0 < d < 2^125. The prover suggests
// q, but both sides of 0 <= n - qd < d are independently bounded.
fn divmod(n: &Wire, d: &Wire) -> Result<(Wire, Wire)> {
    let hint = || {
        let den = u128::from_le_bytes(
            d.value()?.into_bigint().to_bytes_le()[..16]
                .try_into()
                .unwrap(),
        )
        .max(1);
        let mut q = 0u128;
        let mut rem = 0u128;
        for bit in n.value()?.into_bigint().to_bits_be() {
            rem = rem * 2 + u128::from(bit);
            q <<= 1;
            if rem >= den {
                rem -= den;
                q += 1;
            }
        }
        Ok(Fr::from(q))
    };
    let cs = n.cs().or(d.cs());
    let q = if cs.is_none() {
        Wire::Constant(hint()?)
    } else {
        Wire::new_witness(cs, hint)?
    };
    let r = checked_remainder(n, d, &q)?;
    Ok((q, r))
}
fn checked_remainder(n: &Wire, d: &Wire, q: &Wire) -> Result<Wire> {
    let _ = q.bounded_bits(125)?;
    let r = n - q * d;
    let _ = r.bounded_bits(125)?;
    let _ = (d - &r - constant(1)).bounded_bits(125)?;
    Ok(r)
}
fn math(fixed: bool, op: char, x: Cell, y: Cell, live: &Bit) -> Result<Cell> {
    let mut ok = x.numeric()? & y.numeric()?;
    if op == '/' {
        ok &= y.value.is_neq(&constant(0))?;
    }
    let a = (&ok & live).select(&x.value, &constant(0))?;
    let b = (&ok & live).select(&y.value, &constant(1))?;
    let scale = Wire::Constant(Fr::from(SCALE));
    let v = match op {
        '+' => a + b,
        '-' => a - b,
        _ => {
            let (a, na) = magnitude(&a)?;
            let (b, nb) = magnitude(&b)?;
            let (q, r) = if op == '*' {
                divmod(&(&a * &b), &scale)?
            } else {
                divmod(&(&a * &scale), &b)?
            };
            let q = if op == '*' {
                r.require_zero()?;
                q
            } else {
                let bits = (&r + &r - &b + Fr::from(1u128 << 126)).bounded_bits(127)?;
                q + Wire::from(bits[126].clone())
            };
            (na ^ nb).select(&(constant(0) - &q), &q)?
        }
    };
    let result = if op == '/' {
        Cell::number(v, Bit::TRUE, Bit::FALSE)?
    } else if fixed {
        // Both integer intervals and their result fit i64. No conversion
        // to the decimal or binary64 tier can occur on this path.
        let decimal = x.is(DEC)? | y.is(DEC)?;
        let whole = !&decimal & (x.is(DEC_ZERO)? | y.is(DEC_ZERO)?);
        // Keep the planned integer range as a circuit invariant too.
        let integer = &ok & live & !(&decimal | &whole);
        let raw =
            integer.select(&v, &constant(0))? * Fr::from(SCALE).inverse().expect("nonzero scale");
        let _ = (raw + Fr::from(1u64 << 63)).bounded_bits(64)?;
        Cell::number(v, decimal, whole)?
    } else {
        integral::binary(op, &x, &y, v, &(&ok & live))?
    };
    Cell::choose(&ok, &result, &Cell::empty())
}
fn unary(f: &Function, x: &Cell, live: &Bit) -> Result<Cell> {
    let ok = x.numeric()?;
    let (m, neg) = magnitude(&(&ok & live).select(&x.value, &constant(0))?)?;
    let abs = matches!(f, Function::Abs);
    let value = if abs {
        m
    } else {
        let scale = Wire::Constant(Fr::from(SCALE));
        let (q, r) = divmod(&m, &scale)?;
        let more = match f {
            Function::Floor => neg.clone() & r.is_neq(&constant(0))?,
            Function::Ceil => !&neg & r.is_neq(&constant(0))?,
            _ => {
                let bits = (&r + &r - &scale + Fr::from(1u128 << 62)).bounded_bits(63)?;
                &bits[62] & !(&neg & (&r + &r).is_eq(&scale)?)
            }
        };
        let n = (q + Wire::from(more)) * scale;
        neg.select(&(constant(0) - &n), &n)?
    };
    let result = integral::unary(x, &(&ok & live), value, abs)?;
    Cell::choose(&ok, &result, &Cell::empty())
}

fn temporal(f: &Function, x: &Cell, id: &Wire, live: &Bit) -> Result<Cell> {
    use Function::*;
    let zoned = x.is(DATETIME)?;
    let ok = live & (&zoned | x.is(LOCAL_TIME)?);
    let code = ok.select(&(id - Fr::from(TIME_BASE)), &constant(0))?;
    let bits = code.bounded_bits(64)?;
    let field = |a, b| Bit::le_bits_to_fp(&bits[a..b]);
    let result = match f {
        Tz | Timezone => {
            let h = field(42, 46)?;
            let m = field(46, 52)?;
            if matches!(f, Timezone) {
                let unsigned = &h * Fr::from(60) + &m;
                let value = bits[40].select(&(constant(0) - &unsigned), &unsigned)?;
                let d = Cell {
                    id: &value + Fr::from(DURATION_BASE),
                    kind: constant(DURATION),
                    value,
                    sure: true,
                };
                Cell::choose(&zoned, &d, &Cell::empty())?
            } else {
                let mut bytes = vec![bits[40].select(&constant(46), &constant(44))?];
                for v in [h, m] {
                    let (q, r) = divmod(&v, &constant(10))?;
                    if bytes.len() > 1 {
                        bytes.push(constant(59));
                    }
                    bytes.extend([q + Fr::from(49), r + Fr::from(49)]);
                }
                let z = fixed(Literal::new_simple_literal("Z").into());
                let none = fixed(Literal::new_simple_literal("").into());
                Cell::choose(
                    &bits[41],
                    &text::simple(&bytes),
                    &Cell::choose(&bits[40], &z, &none)?,
                )?
            }
        }
        Seconds => {
            let fractional = &bits[62] | &bits[63];
            let v = field(34, 40)? * Fr::from(SCALE) + field(52, 62)? * Fr::from(SCALE / 1000);
            Cell::number(v, fractional.clone(), !fractional)?
        }
        _ => integer(match f {
            Year => field(0, 14)?,
            Month => field(14, 18)?,
            Day => field(18, 23)?,
            Hours => field(23, 28)?,
            _ => field(28, 34)?,
        })?,
    };
    Cell::choose(&ok, &result, &Cell::empty())
}
pub(super) fn wide_integer(x: &Cell, live: &Bit) -> Result<Bit> {
    use ark_ff::Field;
    let n = (live & x.is(INT)?).select(&x.value, &constant(0))?
        * Fr::from(SCALE).inverse().expect("nonzero scale");
    Ok(!integral::Integral::new(n)?.fits()?)
}

impl Database {
    // A missing variable is skipped. An exhausted COALESCE raises an
    // error. IF retains only the status of the branch it selected.
    pub(super) fn aggregate_operand(
        &self,
        e: &Expr,
        row: &Row,
        graph: Option<usize>,
    ) -> Result<(Cell, Bit)> {
        if let Expr::If(t, a, b) = e {
            let cond = self.test(t, row, graph)?;
            let branch = |expr, on: Bit| {
                let mut r = row.clone();
                r.live &= on;
                self.aggregate_operand(expr, &r, graph)
            };
            let (yes, error_yes) = branch(a, cond.yes())?;
            let (no, error_no) = branch(b, cond.no())?;
            let chosen = Cell::choose(&cond.1, &yes, &no)?;
            let error = !&cond.0 | cond.1.select(&error_yes, &error_no)?;
            return Ok((Cell::choose(&cond.0, &chosen, &Cell::empty())?, error));
        }
        let cell = self.expr(e, row, graph)?;
        let error = match e {
            Expr::Term(_) => Bit::FALSE,
            _ => !cell.bound()?,
        };
        Ok((cell, error))
    }
    pub(in crate::plan) fn expr(&self, e: &Expr, row: &Row, graph: Option<usize>) -> Result<Cell> {
        Ok(self.settle(self.value(e, row, graph)?))
    }
    fn value(&self, e: &Expr, row: &Row, graph: Option<usize>) -> Result<Cell> {
        let get = |x| self.expr(x, row, graph);
        match e {
            Expr::Term(a) => Ok(self.atom(a, row)),
            Expr::Plus(a) => {
                let x = get(a)?;
                Cell::choose(&x.numeric()?, &x, &Cell::empty())
            }
            Expr::Truth(t) => Ok(self.literal(boolean(self.test(t, row, graph)?)?)),
            Expr::If(..) => Ok(self.aggregate_operand(e, row, graph)?.0),
            Expr::Coalesce(args) => {
                let mut x = Cell::empty();
                let mut r = row.clone();
                for arg in args {
                    let bound = x.bound()?;
                    r.live &= !&bound;
                    x = Cell::choose(&bound, &x, &self.expr(arg, &r, graph)?)?;
                }
                Ok(x)
            }
            Expr::Math(op, a, b, fixed) => Ok(self.literal(math(
                fixed.get().copied().unwrap_or(false),
                *op,
                get(a)?,
                get(b)?,
                &row.live,
            )?)),
            // The only function here that gives an IRI. It adds the scope.
            Expr::Call(Function::Datatype, args) => {
                let x = get(&args[0])?;
                text::call(
                    &Function::Datatype,
                    &[x],
                    None,
                    &row.live,
                    &self.iri_scope(),
                )
            }
            Expr::Call(f, args) => Ok(self.literal(self.call(f, args, row, graph)?)),
        }
    }
    // The plain encoding of the literal that a function returns, if any.
    fn call(&self, f: &Function, args: &[Expr], row: &Row, graph: Option<usize>) -> Result<Cell> {
        let get = |x| self.expr(x, row, graph);
        use Function::*;
        let cells = args.iter().map(get).collect::<Result<Vec<_>>>()?;
        let x = &cells[0];
        let b = match f {
            Custom(dt) => {
                (x.is(STRING)? | x.is(LONG)?).conditional_enforce_equal(&Bit::FALSE, &row.live)?;
                let number = x.numeric()?;
                let ok = &number | x.is(BOOL)?;
                if dt.as_str().ends_with("#boolean") {
                    return boolean(Truth(ok, x.value.is_neq(&constant(0))?));
                }
                let (m, neg) = magnitude(&(&number & &row.live).select(&x.value, &constant(0))?)?;
                let (q, _) = divmod(&m, &Wire::Constant(Fr::from(SCALE)))?;
                let signed = neg.select(&(constant(0) - &q), &q)?;
                let v = x.is(BOOL)?.select(&x.value, &signed)?;
                let fits = integral::Integral::new(v.clone())?.fits()?;
                return Cell::choose(&(ok & fits), &integer(v)?, &Cell::empty());
            }
            IsIri => x.is(IRI)?,
            IsBlank => x.is(BLANK)?,
            IsLiteral => !x.is(IRI)? & !x.is(BLANK)?,
            IsNumeric => x.numeric()?,
            Abs | Ceil | Round | Floor => return unary(f, x, &row.live),
            Year | Month | Day | Hours | Minutes | Seconds | Tz | Timezone => {
                return temporal(f, x, &self.bare(x), &row.live)
            }
            Contains | StrStarts | StrEnds | StrBefore | StrAfter => {
                let needle = match &args[1] {
                    _ if !self.registry => None,
                    Expr::Term(Atom::Param(i)) => Some(text::needle(&self.needles, *i, &cells[1])?),
                    _ => Some(text::Needle::new(&cells[1], &row.live)?),
                };
                return self.checked(
                    ShortText,
                    text::call(f, &cells, needle, &row.live, &self.iri_scope()),
                );
            }
            _ => {
                if *f == Lang && self.conditions.contains(ShortText) {
                    self.checked(
                        ShortText,
                        Wire::from(x.is(LONG)?).require_zero_when(&row.live),
                    )?;
                }
                return self.checked(
                    ShortText,
                    text::call(f, &cells, None, &row.live, &self.iri_scope()),
                );
            }
        };
        boolean(Truth(x.bound()?, b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_relations::gr1cs::ConstraintSystem;

    #[test]
    fn quotient_is_unique_and_bounded() {
        let accepts = |num: u64, den: u64, hint: Fr| {
            let cs = ConstraintSystem::new_ref();
            let witness = |v| Wire::new_witness(cs.clone(), || Ok(v)).unwrap();
            let _ = checked_remainder(
                &witness(Fr::from(num)),
                &witness(Fr::from(den)),
                &witness(hint),
            )
            .unwrap();
            cs.is_satisfied().unwrap()
        };
        for n in [15, 16, 17] {
            assert!(accepts(n, 3, Fr::from(5)));
            for wrong in [
                Fr::from(4),
                Fr::from(6),
                -Fr::from(1),
                Fr::from(1u128 << 125),
            ] {
                assert!(!accepts(n, 3, wrong));
            }
        }
        assert!(!accepts(0, 0, Fr::from(0)));
    }
}

#[cfg(test)]
mod masking {
    use super::*;
    use crate::plan::Atom;

    // Exercise lazy evaluation below admission, even with a non-representable
    // RHS. The compiler would otherwise reject this product before synthesis.
    #[test]
    fn skipped_products_never_require_exact_rescaling() {
        let db = Database::default();
        let mut row = Row::unit();
        let tiny = Cell::number(constant(1), Bit::TRUE, Bit::FALSE).unwrap();
        row.bind(0, tiny).unwrap();
        row.bind(1, fixed(Literal::from(false).into())).unwrap();
        let arg = Expr::Term(Atom::Var(0));
        let product = Expr::Math(
            '*',
            Box::new(arg.clone()),
            Box::new(arg.clone()),
            Default::default(),
        );
        let rhs = Test::Ebv(product.clone());
        let yes = Test::Ebv(arg.clone());
        let no = Test::Ebv(Expr::Term(Atom::Var(1)));
        let and = Test::And(Box::new(no.clone()), Box::new(rhs.clone()));
        let or = Test::Or(Box::new(yes.clone()), Box::new(rhs.clone()));
        let list = Test::In(arg.clone(), vec![arg.clone(), product.clone()]);
        let branch = Expr::If(
            Box::new(no),
            Box::new(product.clone()),
            Box::new(arg.clone()),
        );
        let fallback = Expr::Coalesce(vec![arg, product]);
        for cs in [Cs::None, ark_relations::gr1cs::ConstraintSystem::new_ref()] {
            let mut r = row.clone();
            for cell in r.cells.values_mut() {
                for field in [&mut cell.id, &mut cell.kind, &mut cell.value] {
                    *field = alloc(&cs, field.value().unwrap()).unwrap();
                }
            }
            assert!(db.test(&and, &r, None).unwrap().no().value().unwrap());
            for t in [&or, &list] {
                assert!(db.test(t, &r, None).unwrap().yes().value().unwrap());
            }
            for e in [&branch, &fallback] {
                assert_eq!(
                    db.expr(e, &r, None).unwrap().value.value().unwrap(),
                    Fr::from(1)
                );
            }
            if cs.is_none() {
                assert!(db.test(&rhs, &r, None).is_err());
            } else {
                assert!(cs.is_satisfied().unwrap());
                db.test(&rhs, &r, None).unwrap();
                assert!(!cs.is_satisfied().unwrap());
            }
        }
    }
}
