//! Suite-key bridge for the standalone grouping relation.
use crate::{
    credential::SuiteEncoder,
    interp::{Cell, EncodeTerm, Table, Word},
    interp_closed_group::*,
    plan::Var,
    plan_closed::GroupAggregate,
    Error,
};
use sparq_zk::field::{field_from_hex_str_strict, field_to_be_bytes_32, Fr};
fn field(w: Word) -> Fr {
    field_from_hex_str_strict(&w.iter().map(|b| format!("{b:02x}")).collect::<String>())
        .expect("canonical word")
}
fn prefix() -> Fr {
    let mut w = [0; 32];
    w[1] = 1;
    field(w)
}
fn normalize(mut c: Cell) -> Result<Cell, Error> {
    if c.bound && c.kind == 3 && c.key_class == 1 {
        if c.key[0] != 0 || c.key[1] != 1 {
            return Err(Error::Invalid("suite numeric key prefix".into()));
        }
        c.key[1] = 0;
        c.lang = [0; 32];
    }
    Ok(c)
}
struct Codec;
impl NumericCodec for Codec {
    fn types(&self) -> NumericTypes {
        IntegerCodec::new(SuiteEncoder)
            .expect("suite numeric datatypes")
            .types()
    }
    fn encode_numeric(&self, key: Word, decimal: bool) -> Result<Cell, Error> {
        let lexical = key_lexical(key, decimal)?;
        let datatype = if decimal { "decimal" } else { "integer" };
        normalize(
            SuiteEncoder.encode(
                &oxrdf::Literal::new_typed_literal(
                    lexical,
                    oxrdf::NamedNode::new_unchecked(format!(
                        "http://www.w3.org/2001/XMLSchema#{datatype}"
                    )),
                )
                .into(),
            )?,
        )
    }
}
// Comparison keys discard fractional places after the eighteenth. Read
// the original lexical to preserve Dec's signed mantissa and written scale.
// Integration with the expression lane will select its shared promoting
// accumulator for float, double and operations that promote to IEEE.
fn opened_total(values: &[Cell], average: bool) -> Result<Cell, Error> {
    use sparq_substrate::numeric::{ArithOp, Num};
    let exact = |v| matches!(v, Num::Int(_) | Num::Dec(_));
    let mut sum = Num::Int(0);
    for cell in values {
        let [text, datatype, _] = cell.opening.parts();
        let Some(value) = Num::of_parts(text, datatype).filter(|v| exact(*v)) else {
            return Ok(Cell::default());
        };
        let Some(next) = sum.binop(value, ArithOp::Add).filter(|v| exact(*v)) else {
            return Ok(Cell::default());
        };
        sum = next;
    }
    if average && !values.is_empty() {
        let Some(mean) = sum
            .binop(Num::Int(values.len() as i64), ArithOp::Div)
            .filter(|v| exact(*v))
        else {
            return Ok(Cell::default());
        };
        sum = mean;
    }
    let mut text = sum.lexical();
    if let Some(dot) = text.find('.') {
        text.truncate(text.trim_end_matches('0').len().max(dot + 2));
    }
    let term = oxrdf::Literal::new_typed_literal(text, sum.datatype()).into();
    normalize(SuiteEncoder.encode(&term)?)
}

pub(crate) fn evaluate(
    input: &Table,
    schema: &[Var],
    keys: &[Var],
    aggregates: &[GroupAggregate],
    capacity: usize,
) -> Result<Table, Error> {
    let column = |v: &Var| schema.iter().position(|x| x == v).expect("group schema");
    let normalized = Table {
        rows: input
            .rows
            .iter()
            .map(|r| r.iter().copied().map(normalize).collect())
            .collect::<Result<_, _>>()?,
    };
    let spec = GroupSpec {
        input_width: schema.len(),
        columns: keys.iter().map(column).collect(),
        aggregates: aggregates
            .iter()
            .map(|a| Aggregate {
                kind: a.kind,
                column: a.operand.as_ref().map(column),
                distinct: a.distinct,
            })
            .collect(),
        having: None,
        capacity,
    };
    let errors: Vec<_> = input
        .rows
        .iter()
        .map(|row| {
            aggregates
                .iter()
                .map(|a| a.evaluated && a.operand.is_some_and(|v| !row[column(&v)].bound))
                .collect()
        })
        .collect();
    let mut result = group_with(&normalized, &errors, &spec, &Codec, Some(opened_total))?;
    let lang = SuiteEncoder.encode(&oxrdf::Literal::from(0).into())?.lang;
    for r in &mut result.rows {
        for c in r {
            if c.bound && c.kind == 3 && c.key_class == 1 {
                c.key = field_to_be_bytes_32(&(field(c.key) + prefix()));
                c.lang = lang;
            }
        }
    }
    Ok(result)
}
