//! Reference path evaluation over the selected graph and exact single-step table.

use super::*;
use crate::plan_closed::PathQuantifier as Q;
use std::collections::{BTreeMap, VecDeque};

pub(super) fn reach(
    edges: &[Row],
    nodes: impl Iterator<Item = Cell>,
    start: Option<Cell>,
    origins: Option<(&[Row], usize)>,
    quantifier: Q,
    limit: usize,
) -> Result<Vec<Row>, Error> {
    let mut payloads = BTreeMap::new();
    for cell in start.into_iter().chain(nodes) {
        payloads.entry(cell.identity()).or_insert(cell);
    }
    let allowed = origins.map(|(rows, column)| {
        rows.iter()
            .map(|row| row[column].identity())
            .collect::<BTreeSet<_>>()
    });
    let accepts = |s: Cell| {
        allowed
            .as_ref()
            .is_none_or(|set| set.contains(&s.identity()))
    };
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
                if accepts(s) {
                    insert(s, s, &mut pending)?;
                }
            }
        }
    }
    for edge in edges {
        if accepts(edge[0]) && start.is_none_or(|s| s.same_term(edge[0])) {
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
    // PathMatch projects the same columns as the generated ops_path::bind call.
    let columns = vars
        .iter()
        .map(|&v| {
            ends.iter()
                .rposition(|s| *s == Slot::Variable(v))
                .expect("path column")
        })
        .collect::<Vec<_>>();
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
    // Like ops_path::negated, scan the surviving endpoint pairs in source order.
    let pairs = source
        .iter()
        .filter(|[_, p, _]| {
            !excluded
                .iter()
                .any(|&c| p.same_term(params[c as usize].expect("excluded predicate")))
        })
        .map(|&[s, _, o]| [s, o]);
    scan_rows(ends, vars, pairs, params, None)
}

fn endpoints_match(ends: &[Slot; 2], pair: [Cell; 2], params: &[Option<Cell>]) -> bool {
    let same_endpoint = matches!(ends, [Slot::Variable(a), Slot::Variable(b)] if a == b);
    (!same_endpoint || pair[0].same_term(pair[1]))
        && ends.iter().zip(pair).all(|(end, c)| match end {
            Slot::Variable(_) => true,
            Slot::Parameter(p) => c.same_term(params[*p as usize].expect("path endpoint")),
        })
}
