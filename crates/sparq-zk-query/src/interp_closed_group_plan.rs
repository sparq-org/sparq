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
pub(crate) fn evaluate(
    input: &Table,
    schema: &[Var],
    keys: &[Var],
    aggregates: &[GroupAggregate],
    capacity: usize,
    lexical: &mut crate::lexical::Terms,
) -> Result<Table, Error> {
    let column = |v: &Var| schema.iter().position(|x| x == v).expect("group schema");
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
    let errors: Vec<Vec<bool>> = input
        .rows
        .iter()
        .map(|row| {
            aggregates
                .iter()
                .map(|a| {
                    a.expression
                        && a.operand.as_ref().is_some_and(|v| !row[column(v)].bound)
                        && a.missing.as_ref().is_none_or(|v| !row[column(v)].bound)
                })
                .collect()
        })
        .collect::<Vec<_>>();
    if aggregates.iter().any(|a| a.lexical) {
        let mut rows = Vec::new();
        for members in partitions(input, &spec.columns) {
            let mut row: Vec<_> = spec
                .columns
                .iter()
                .map(|&c| input.rows[members[0]][c])
                .collect();
            for (m, (&item, aggregate)) in spec.aggregates.iter().zip(aggregates).enumerate() {
                let selected = selected_members(input, &members, &errors, m, item);
                let value = |&i: &usize| item.column.map_or(Cell::default(), |c| input.rows[i][c]);
                let cells = selected.iter().map(value);
                let result = match item.kind {
                    AggregateKind::CountAll | AggregateKind::Count => {
                        let n = if item.kind == AggregateKind::CountAll {
                            selected.len()
                        } else {
                            cells.filter(|v| v.bound).count()
                        };
                        SuiteEncoder.encode(&oxrdf::Literal::from(n as i64).into())?
                    }
                    AggregateKind::Sample => cells
                        .filter(|v| v.bound)
                        .min_by_key(|&v| crate::interp::row_key(&[v]))
                        .unwrap_or_default(),
                    _ if aggregate.total() && selected.iter().any(|&i| errors[i][m]) => {
                        Cell::default()
                    }
                    _ => lexical.aggregate(aggregate, cells)?,
                };
                row.push(result);
            }
            rows.push(row);
        }
        rows.sort_by_key(|row| crate::interp::row_key(row));
        return Ok(Table { rows });
    }
    let normalized = Table {
        rows: input
            .rows
            .iter()
            .map(|r| r.iter().copied().map(normalize).collect())
            .collect::<Result<_, _>>()?,
    };
    let mut result = group(&normalized, &errors, &spec, &Codec)?;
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
