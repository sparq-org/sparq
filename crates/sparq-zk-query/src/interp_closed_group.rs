//! Grouping and aggregates, for private groups and for groups that the planner
//! evaluates. Groups use RDF term identity, including the credential scope of
//! a blank node. Rows keep their order inside a group, which settles ties.
use crate::{
    credential::SuiteEncoder,
    interp::{row_key, Cell, EncodeTerm, Table, Word},
    numeric::{beyond, plain, Number},
    plan::Var,
    plan_closed::GroupAggregate,
    value_order::Position,
    Error,
};
use oxrdf::{Literal, Term};
use sparq_substrate::numeric::ArithOp;
use sparq_zk::field::{field_from_hex_str_strict, field_to_be_bytes_32, Fr};

const SCALE: u64 = 1_000_000_000_000_000_000;

fn offset() -> Word {
    let mut w = [0; 32];
    w[2] = 0x80;
    w
}

fn field(w: Word) -> Fr {
    let hex: String = w.iter().map(|b| format!("{b:02x}")).collect();
    field_from_hex_str_strict(&hex).expect("validated field word")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggregateKind {
    CountAll,
    Count,
    Sum,
    Min,
    Max,
    Avg,
    Sample,
}

/// Every group of the input with its outputs, in cell order.
pub(crate) fn evaluate(
    input: &Table,
    schema: &[Var],
    keys: &[Var],
    aggregates: &[GroupAggregate],
    lexical: &mut crate::lexical::Terms,
) -> Result<Table, Error> {
    use AggregateKind as K;
    let column = |v: &Var| schema.iter().position(|x| x == v).expect("group schema");
    let columns: Vec<_> = keys.iter().map(column).collect();
    let mut rows = Vec::new();
    for members in partitions(input, &columns) {
        let mut row: Vec<_> = columns.iter().map(|&c| input.rows[members[0]][c]).collect();
        for aggregate in aggregates {
            // COUNT(*) compares whole rows.
            let operand = aggregate.operand.as_ref().map(column);
            let mut values: Vec<&[Cell]> = members
                .iter()
                .map(|&i| operand.map_or(&input.rows[i][..], |c| &input.rows[i][c..=c]))
                .collect();
            if aggregate.distinct {
                let mut seen = std::collections::BTreeSet::new();
                values.retain(|row| seen.insert(row_key(row)));
            }
            let count = |n: usize| SuiteEncoder.encode(&Literal::from(n as i64).into());
            let cells = values.iter().filter_map(|row| row.first()).copied();
            row.push(match aggregate.kind {
                K::CountAll => count(values.len())?,
                K::Count => count(cells.filter(|c| c.bound).count())?,
                K::Sample => cells
                    .filter(|c| c.bound)
                    .min_by_key(|&c| row_key(&[c]))
                    .unwrap_or_default(),
                K::Sum | K::Avg | K::Min | K::Max => {
                    lexical.aggregate(aggregate.kind, &cells.collect::<Vec<_>>())?
                }
            });
        }
        rows.push(row);
    }
    rows.sort_by_key(|row| row_key(row));
    Ok(Table { rows })
}

fn partitions(input: &Table, columns: &[usize]) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = vec![];
    for (i, row) in input.rows.iter().enumerate() {
        let same = |g: &&mut Vec<usize>| {
            let first = &input.rows[g[0]];
            columns.iter().all(|&c| row[c].same_term(first[c]))
        };
        if let Some(members) = groups.iter_mut().find(same) {
            members.push(i);
        } else {
            groups.push(vec![i]);
        }
    }
    if input.rows.is_empty() && columns.is_empty() {
        groups.push(vec![]);
    }
    groups
}

/// The member that MIN or MAX selects. `None` is an unbound or failed operand.
/// MIN then has no value and MAX ignores it. Of ties, MIN takes the first and
/// MAX the last.
pub(crate) fn extremum(maximum: bool, members: &[Option<&Term>]) -> Result<Option<usize>, Error> {
    let mut best: Option<(usize, Position)> = None;
    let mut failed = false;
    for (i, term) in members.iter().enumerate() {
        failed |= term.is_none();
        if term.is_none() {
            continue;
        }
        let next = Position::of(*term)?;
        let replaces = best.as_ref().is_none_or(
            |(_, best)| {
                if maximum {
                    next >= *best
                } else {
                    next < *best
                }
            },
        );
        if replaces {
            best = Some((i, next));
        }
    }
    Ok(best.filter(|_| maximum || !failed).map(|(i, _)| i))
}

/// SUM or AVG in row order. A member without a number leaves no value, except
/// that AVG is zero if no member has a value at all. A partial sum outside the
/// exact range is refused unless some member is not a number.
pub(crate) fn total(average: bool, members: &[Option<&Term>]) -> Result<Option<Term>, Error> {
    if average && members.iter().all(Option::is_none) {
        return Ok(Some(Literal::from(0).into()));
    }
    let mut sum = Ok(Number::integer(0));
    for term in members {
        let Some(Term::Literal(l)) = term else {
            return Ok(None);
        };
        sum = match (sum, Number::of(l)) {
            (sum, Some(n)) => sum.and_then(|s| Ok(s.binop(n, ArithOp::Add)?.expect("numeric sum"))),
            _ if plain(l) => Err(beyond()),
            _ => return Ok(None),
        };
    }
    let sum = sum?;
    let value = if average {
        sum.binop(Number::integer(members.len() as i128), ArithOp::Div)?
            .expect("nonzero count")
    } else {
        sum
    };
    Ok(Some(crate::numeric::result(value, !average)))
}

// Integer long division stays outside the circuit. The circuit enforces exact
// field division and range checks; the codec converts the resulting scaled key
// into a canonical lexical form for the existing term encoder.
fn div_small(w: Word, divisor: u64) -> (Word, u64) {
    let mut out = [0; 32];
    let mut remainder = 0u128;
    for (i, b) in w.into_iter().enumerate() {
        let n = remainder * 256 + u128::from(b);
        out[i] = (n / u128::from(divisor)) as u8;
        remainder = n % u128::from(divisor);
    }
    (out, remainder as u64)
}

pub(crate) fn key_lexical(key: Word, decimal: bool) -> Result<String, Error> {
    if key[..2] != [0; 2] {
        return Err(Error::Capacity("aggregate numeric range".into()));
    }
    let negative = key < offset();
    let value = field(key) - field(offset());
    let magnitude = field_to_be_bytes_32(&if negative { -value } else { value });
    let (mut integer, fraction) = div_small(magnitude, SCALE);
    if !decimal && fraction != 0 {
        return Err(Error::Invalid("aggregate integer key is fractional".into()));
    }
    let mut digits = vec![];
    while integer != [0; 32] {
        let (q, r) = div_small(integer, 10);
        digits.push((b'0' + r as u8) as char);
        integer = q;
    }
    if digits.is_empty() {
        digits.push('0');
    }
    let mut lexical: String = digits.into_iter().rev().collect();
    if negative {
        lexical.insert(0, '-');
    }
    if decimal {
        let fraction = format!("{fraction:018}");
        lexical.push('.');
        lexical.push_str(if fraction.trim_end_matches('0').is_empty() {
            "0"
        } else {
            fraction.trim_end_matches('0')
        });
    }
    Ok(lexical)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_lexical_conversion_and_integrality() {
        let zero = field(offset());
        let scaled = Fr::from(SCALE);
        assert_eq!(
            key_lexical(field_to_be_bytes_32(&(zero - scaled * Fr::from(12))), false).unwrap(),
            "-12"
        );
        assert_eq!(
            key_lexical(field_to_be_bytes_32(&(zero - scaled / Fr::from(2))), true).unwrap(),
            "-0.5"
        );
        assert_eq!(key_lexical(offset(), true).unwrap(), "0.0");
        assert!(key_lexical(field_to_be_bytes_32(&(zero + Fr::from(1))), false).is_err());
    }
}
