//! Complete grouping over checked RDF operands. Every generated group
//! uses the same membership, DISTINCT and failed-operand rules.
use crate::{
    credential::SuiteEncoder,
    interp::{Cell, EncodeTerm, Table},
    interp_closed_group::{partitions, selected_members, Aggregate, AggregateKind},
    plan::Var,
    plan_closed::GroupAggregate,
    Error,
};

pub(crate) fn evaluate(
    input: &Table,
    schema: &[Var],
    keys: &[Var],
    aggregates: &[GroupAggregate],
    lexical: &mut crate::lexical::Terms,
) -> Result<Table, Error> {
    let column = |v: &Var| schema.iter().position(|x| x == v).expect("group schema");
    let columns: Vec<_> = keys.iter().map(column).collect();
    let errors: Vec<Vec<bool>> = input
        .rows
        .iter()
        .map(|row| {
            aggregates
                .iter()
                .map(|a| {
                    a.fails_unbound() && a.operand.as_ref().is_some_and(|v| !row[column(v)].bound)
                })
                .collect()
        })
        .collect::<Vec<_>>();
    let mut rows = Vec::new();
    for members in partitions(input, &columns) {
        let mut row: Vec<_> = columns.iter().map(|&c| input.rows[members[0]][c]).collect();
        for (m, aggregate) in aggregates.iter().enumerate() {
            let item = Aggregate {
                kind: aggregate.kind,
                column: aggregate.operand.as_ref().map(column),
                distinct: aggregate.distinct,
            };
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
                // AVG of no values is zero, whatever the operands failed on.
                _ if aggregate.total()
                    && selected.iter().any(|&i| errors[i][m])
                    && (item.kind == AggregateKind::Sum || cells.clone().any(|v| v.bound)) =>
                {
                    Cell::default()
                }
                _ => lexical.aggregate(aggregate, cells)?,
            };
            row.push(result);
        }
        rows.push(row);
    }
    rows.sort_by_key(|row| crate::interp::row_key(row));
    Ok(Table { rows })
}
