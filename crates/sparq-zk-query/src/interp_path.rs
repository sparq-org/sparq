//! Reference path evaluation over the selected graph and exact single-step table.

use super::*;
use crate::plan_closed::PathQuantifier as Q;
use std::collections::{BTreeMap, VecDeque};

pub(super) fn reach(
    edges: &[Row],
    nodes: impl Iterator<Item = Cell>,
    start: Option<Cell>,
    quantifier: Q,
    limit: usize,
) -> Result<Vec<Row>, Error> {
    let mut payloads = BTreeMap::new();
    for cell in start.into_iter().chain(nodes) {
        payloads.entry(cell.identity()).or_insert(cell);
    }
    let mut seen = BTreeSet::new();
    let mut pending = VecDeque::new();
    let mut output = Vec::new();
    let mut insert = |s: Cell, o: Cell, queue: &mut VecDeque<_>| {
        if seen.insert((s.identity(), o.identity())) {
            if output.len() == limit {
                return Err(Error::Capacity("property path reachability table".into()));
            }
            output.push(vec![payloads[&s.identity()], payloads[&o.identity()]]);
            queue.push_back((s, o));
        }
        Ok(())
    };
    if quantifier != Q::OneOrMore {
        if let Some(s) = start {
            insert(s, s, &mut pending)?;
        } else {
            for &s in payloads.values() {
                insert(s, s, &mut pending)?;
            }
        }
    }
    for edge in edges {
        if start.is_none_or(|s| s.same_term(edge[0])) {
            insert(edge[0], edge[1], &mut pending)?;
        }
    }
    if quantifier != Q::ZeroOrOne {
        while let Some((source, tail)) = pending.pop_front() {
            for edge in edges {
                if tail.same_term(edge[0]) {
                    insert(source, edge[1], &mut pending)?;
                }
            }
        }
    }
    Ok(output)
}

pub(super) fn bind(
    rows: &[Row],
    ends: &[Slot; 2],
    vars: &[Var],
    params: &[Option<Cell>],
) -> Vec<Row> {
    let columns = columns(ends, vars);
    rows.iter()
        .filter(|r| endpoints_match(ends, [r[0], r[1]], params))
        .map(|r| columns.iter().map(|&i| r[i]).collect())
        .collect()
}

pub(super) fn negated(
    source: &[[Cell; 3]],
    ends: &[Slot; 2],
    excluded: &[ParameterId],
    vars: &[Var],
    params: &[Option<Cell>],
) -> Vec<Row> {
    let columns = columns(ends, vars);
    let mut seen = BTreeSet::new();
    source
        .iter()
        .filter_map(|&[s, p, o]| {
            let pair = [s, o];
            if excluded
                .iter()
                .any(|&c| p.same_term(params[c as usize].expect("excluded predicate")))
                || !endpoints_match(ends, pair, params)
            {
                return None;
            }
            let row = columns.iter().map(|&i| pair[i]).collect::<Row>();
            seen.insert(row_key(&row)).then_some(row)
        })
        .collect()
}

fn columns(ends: &[Slot; 2], vars: &[Var]) -> Vec<usize> {
    vars.iter()
        .map(|&v| {
            ends.iter()
                .rposition(|s| *s == Slot::Variable(v))
                .expect("path column")
        })
        .collect()
}

fn endpoints_match(ends: &[Slot; 2], pair: [Cell; 2], params: &[Option<Cell>]) -> bool {
    let same_endpoint = matches!(ends, [Slot::Variable(a), Slot::Variable(b)] if a == b);
    (!same_endpoint || pair[0].same_term(pair[1]))
        && ends.iter().zip(pair).all(|(end, c)| match end {
            Slot::Variable(_) => true,
            Slot::Parameter(p) => c.same_term(params[*p as usize].expect("path endpoint")),
        })
}
