//! Host mirror of the shared exact expression bucket over checked suite keys.
//! Values use signed scaled magnitudes; errors and capacity refusals remain distinct.
use crate::{
    interp::{Cell, Word, DECIMAL_DATATYPE, INTEGER_DATATYPES},
    plan::{Compare, Slot, Var},
    Error,
};
use sparq_merkle_suite::keys::key_class;
use sparq_zk::field::{field_from_hex_str_strict, field_to_be_bytes_32, Fr};
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Integer {
    Term(Slot),
    Add(Box<Integer>, Box<Integer>),
    Subtract(Box<Integer>, Box<Integer>),
    Multiply(Box<Integer>, Box<Integer>),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub op: Compare,
    pub left: Integer,
    pub right: Integer,
}
fn field(w: Word) -> Fr {
    field_from_hex_str_strict(&w.iter().map(|b| format!("{b:02x}")).collect::<String>())
        .expect("canonical cell")
}
fn offset() -> Fr {
    "883423532389192164791648750371459257913741948437809479060803100646309888"
        .parse()
        .unwrap()
}
const SCALE: i128 = 1_000_000_000_000_000_000;
pub(crate) const EXACT_BITS: u32 = 125;
const LIMIT: i128 = 1i128 << EXACT_BITS;
fn checked(n: i128) -> Result<i128, Error> {
    if n.unsigned_abs() >= LIMIT as u128 {
        Err(Error::Capacity("numeric capacity".into()))
    } else {
        Ok(n)
    }
}
fn signed(n: Fr, negative: bool) -> Result<i128, Error> {
    let bytes = field_to_be_bytes_32(&n);
    if bytes[..16] != [0; 16] || bytes[16] >= 128 {
        return Err(Error::Capacity(
            "numeric capacity or exact precision".into(),
        ));
    }
    let magnitude = u128::from_be_bytes(bytes[16..].try_into().unwrap()) as i128;
    checked(if negative { -magnitude } else { magnitude })
}
// Comparisons consume a scaled value, never a materialized numeric literal.
// Keep raw term kinds until we know whether the consumer is arithmetic or '='.
enum Operand {
    Number(i128),
    NonNumeric,
    Error,
}

impl Integer {
    pub(crate) fn visit_variables(&self, visit: &mut impl FnMut(Var)) {
        match self {
            Self::Term(Slot::Variable(v)) => visit(*v),
            Self::Term(Slot::Parameter(_)) => (),
            Self::Add(a, b) | Self::Subtract(a, b) | Self::Multiply(a, b) => {
                a.visit_variables(visit);
                b.visit_variables(visit);
            }
        }
    }

    /// Arithmetic parameters are fresh per occurrence. Reuse the first
    /// constant slot of a folded subtree, preserving all other slot indices.
    pub(crate) fn fold(&mut self, plan: &mut crate::plan::Plan) {
        let (Self::Add(a, b) | Self::Subtract(a, b) | Self::Multiply(a, b)) = self else {
            return;
        };
        let mut constant = true;
        a.visit_variables(&mut |_| constant = false);
        b.visit_variables(&mut |_| constant = false);
        if !constant {
            a.fold(plan);
            b.fold(plan);
            return;
        }
        let Ok(params) =
            crate::interp::parameter_cells(&plan.parameters, &crate::credential::SuiteEncoder)
        else {
            return;
        };
        let Ok(Operand::Number(n)) = self.evaluate(&[], &[], &params, None) else {
            return;
        };
        let magnitude = Fr::from(n.unsigned_abs());
        let key = offset() + if n < 0 { -magnitude } else { magnitude };
        let decimal = n % SCALE != 0;
        let Ok(lexical) =
            crate::interp_closed_group::key_lexical(field_to_be_bytes_32(&key), decimal)
        else {
            return;
        };
        let mut first = &*self;
        while let Self::Add(a, _) | Self::Subtract(a, _) | Self::Multiply(a, _) = first {
            first = a;
        }
        let Self::Term(Slot::Parameter(id)) = first else {
            unreachable!()
        };
        let dt = if decimal {
            oxrdf::vocab::xsd::DECIMAL
        } else {
            oxrdf::vocab::xsd::INTEGER
        };
        plan.parameters[*id as usize] =
            crate::plan::Parameter::Term(oxrdf::Literal::new_typed_literal(lexical, dt).into());
        *self = Self::Term(Slot::Parameter(*id));
        plan.disclosure.folded = true;
    }

    fn evaluate(
        &self,
        vars: &[Var],
        row: &[Cell],
        params: &[Option<Cell>],
        terms: Option<&crate::lexical::Terms>,
    ) -> Result<Operand, Error> {
        Ok(match self {
            Self::Term(s) => {
                let c = match s {
                    Slot::Variable(v) => vars
                        .iter()
                        .position(|a| a == v)
                        .map_or(Cell::default(), |i| row[i]),
                    Slot::Parameter(p) => params[*p as usize].expect("term"),
                };
                if !c.bound {
                    return Ok(Operand::Error);
                }
                if c.key_class == key_class::UNREPRESENTABLE {
                    return Err(Error::Capacity("numeric capacity".into()));
                }
                if c.key_class == key_class::DOUBLE {
                    return Err(Error::Unsupported("floating-point arithmetic".into()));
                }
                let integer = INTEGER_DATATYPES.contains(&c.dt);
                let number = integer || c.dt == *DECIMAL_DATATYPE;
                if c.kind != 3 || c.key_class != key_class::DECIMAL || !number {
                    // The key does not always show whether a literal has a value.
                    let distinct = c.kind != 3
                        || crate::value::distinct_from_numbers(&*crate::interp::spelled(c, terms)?);
                    return Ok(if distinct {
                        Operand::NonNumeric
                    } else {
                        Operand::Error
                    });
                }
                let mut key = c.key;
                if key[0] != 0 || key[1] != 1 {
                    return Err(Error::Invalid("numeric key class".into()));
                }
                key[1] = 0;
                let negative = key < field_to_be_bytes_32(&offset());
                let n = field(key) - offset();
                let n = signed(if negative { -n } else { n }, negative)?;
                if integer && n % SCALE != 0 {
                    return Err(Error::Invalid("fractional integer key".into()));
                }
                Operand::Number(n)
            }
            Self::Add(a, b) | Self::Subtract(a, b) | Self::Multiply(a, b) => {
                let a = a.evaluate(vars, row, params, terms)?;
                let b = b.evaluate(vars, row, params, terms)?;
                let (Operand::Number(a), Operand::Number(b)) = (a, b) else {
                    return Ok(Operand::Error);
                };
                Operand::Number(match self {
                    Self::Add(..) => checked(a + b)?,
                    Self::Subtract(..) => checked(a - b)?,
                    _ => {
                        let magnitude = Fr::from(a.unsigned_abs()) * Fr::from(b.unsigned_abs())
                            / Fr::from(SCALE as u128);
                        signed(magnitude, (a < 0) ^ (b < 0))?
                    }
                })
            }
        })
    }
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Term(s) => {
                out.push(0);
                match s {
                    Slot::Variable(v) => {
                        out.push(0);
                        out.extend(v.to_le_bytes());
                    }
                    Slot::Parameter(p) => {
                        out.push(1);
                        out.extend(p.to_le_bytes());
                    }
                }
            }
            Self::Add(a, b) | Self::Subtract(a, b) | Self::Multiply(a, b) => {
                out.push(match self {
                    Self::Add(..) => 1,
                    Self::Subtract(..) => 2,
                    _ => 3,
                });
                a.encode(out);
                b.encode(out);
            }
        }
    }
}
impl Comparison {
    pub(crate) fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = vec![self.op as u8];
        self.left.encode(&mut out);
        self.right.encode(&mut out);
        out
    }
    pub(crate) fn evaluate(
        &self,
        vars: &[Var],
        row: &[Cell],
        params: &[Option<Cell>],
        terms: Option<&crate::lexical::Terms>,
    ) -> Result<(bool, bool), Error> {
        let a = self.left.evaluate(vars, row, params, terms)?;
        let b = self.right.evaluate(vars, row, params, terms)?;
        let (a, b) = match (a, b) {
            (Operand::Number(a), Operand::Number(b)) => (a, b),
            (Operand::NonNumeric, Operand::Number(_))
            | (Operand::Number(_), Operand::NonNumeric)
                if self.op == Compare::Equal =>
            {
                return Ok((false, false))
            }
            _ => return Ok((false, true)),
        };
        Ok((
            match self.op {
                Compare::Equal => a == b,
                Compare::Less => a < b,
                Compare::LessOrEqual => a <= b,
                Compare::Greater => a > b,
                Compare::GreaterOrEqual => a >= b,
            },
            false,
        ))
    }
}
